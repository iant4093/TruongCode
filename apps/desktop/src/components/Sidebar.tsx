// OpenCode-style sidebar (T8) with a deliberate T11 exception: the real
// TruongCode app icon + name sits at the very top-left on every view and is a
// Home button (disabled while setup/loading/reconfigure or update-locked,
// matching the Home row). Top nav is Home (⌘B), Search sessions (no hint) and
// New session (⌘T); below a quiet current-project switcher and a single-line
// "Session" list with hover-revealed ⋯ actions. Settings stays pinned at the
// bottom-left on every view (plus ⌘, and the command palette). Row metadata lives in the row tooltip; macOS gets an
// overlay-titlebar drag spacer above the brand row (so the logo never collides
// with the traffic lights); the brand row's empty area is also a drag region.
import { memo, useMemo } from 'react';
import {
  BellOff,
  ChevronsUpDown,
  Copy,
  CornerDownRight,
  Folder,
  Home,
  Loader2,
  MessageSquare,
  MoreHorizontal,
  Pin,
  Plus,
  RotateCcw,
  Search,
  Settings as SettingsIcon,
  X,
} from 'lucide-react';
import type { SessionDto } from '../contract';
import type { TabView } from '../lib/tabs';
import { BRAND_NAME, brandHomeLabel } from '../lib/brand';
import { layoutSessions, sessionTitle } from '../lib/sessions';
import {
  sessionMeta,
  shortcutHints,
  shortcutTitle,
  workspaceBasename,
  type AppView,
  type ShortcutAria,
  type ShortcutHints,
} from '../lib/view';
import { isTauri } from '../lib/tauri';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { pointFromElement } from '../lib/fieldEdit';
import { PROJECT_MENU_ID } from './ProjectMenu';
import { SESSION_MENU_ID } from './SessionMenu';

export type ShellPhase = 'loading' | 'setup' | 'ready';

const nativeMacTitlebar = typeof navigator !== 'undefined' && /Mac/.test(navigator.platform);
const isMacPlatform = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);
/** Default hints; App passes the effective (rebound) hints as a prop. */
const DEFAULT_HINTS = shortcutHints(isMacPlatform);

function SidebarImpl({
  hints = DEFAULT_HINTS,
  ariaShortcuts,
  view,
  phase,
  sessions,
  pinnedIds,
  unreadIds,
  mutedIds,
  activeSessionId,
  runningSessionId = null,
  workspacePath,
  pendingSessionId,
  resyncing,
  locked,
  projectMenuOpen,
  projectDisabled,
  onOpenHome,
  onOpenSearch,
  onNewSession,
  onOpenSettings,
  onSelectSession,
  onOpenProjectMenu,
  sessionMenuId,
  onOpenSessionMenu,
  tabs,
  canReopenTab,
  onSelectTab,
  onCloseTab,
  onReopenTab,
  onDuplicateTab,
  onOpenTabMenu,
  onProjectContextMenu,
}: {
  /** Effective shortcut hints (follows user rebinds); defaults when omitted. */
  hints?: ShortcutHints;
  /** T50: effective `aria-keyshortcuts` per editable action (unbound omitted). */
  ariaShortcuts?: ShortcutAria;
  view: AppView;
  phase: ShellPhase;
  sessions: readonly SessionDto[];
  /** Pinned top-level session ids (T20): shown first with a small pin icon. */
  pinnedIds: readonly string[];
  /** T31: manual/auto unread marks (suppressed on muted rows). */
  unreadIds: readonly string[];
  /** T31: muted session ids (subtle BellOff marker in the row). */
  mutedIds: readonly string[];
  activeSessionId: string | null;
  /**
   * T56: session whose turn is currently running (may be a different session
   * than the active/displayed one). Its row shows a spinner and stays
   * selectable to return to the live turn.
   */
  runningSessionId?: string | null;
  workspacePath: string;
  pendingSessionId: string | null;
  resyncing: boolean;
  /** True while an update is installing; navigation/conflicting actions lock. */
  locked: boolean;
  /** Kept for shell compatibility; version now lives in Settings' subtitle. */
  appVersion?: string | null;
  /** Open Settings from the always-visible bottom-left footer (⌘, / palette too). */
  onOpenSettings?: () => void;
  /** True while the shared recent-project menu is open. */
  projectMenuOpen: boolean;
  /** True while sync/switch/update state blocks switching projects. */
  projectDisabled: boolean;
  /** Open the Home overview. */
  onOpenHome: () => void;
  /** Open the global Search sessions view. */
  onOpenSearch: () => void;
  onNewSession: () => void;
  onSelectSession: (sessionId: string) => void;
  /** Open the shared recent-project menu anchored to the sidebar switcher. */
  onOpenProjectMenu: (anchor: HTMLElement) => void;
  /** Session whose row action menu is open (null when closed). */
  sessionMenuId: string | null;
  /** Open the row action menu anchored to its ⋯ button, or at a right-click
   *  pointer (same menu items + handlers as the ⋯ menu). */
  onOpenSessionMenu: (sessionId: string, anchor: HTMLElement, point?: ContextMenuPoint) => void;
  /** T27: open the tab context menu at the pointer for a sidebar open tab. */
  onOpenTabMenu?: (tabId: string, anchor: HTMLElement, point: ContextMenuPoint) => void;
  /** T27: open the project-switcher context menu at the pointer. */
  onProjectContextMenu?: (anchor: HTMLElement, point: ContextMenuPoint) => void;
  /** T22 open session tabs shown in the sidebar's Open tabs section. */
  tabs: readonly TabView[];
  canReopenTab: boolean;
  onSelectTab: (tabId: string) => void;
  onCloseTab: (tabId: string) => void;
  onReopenTab: () => void;
  onDuplicateTab: () => void;
}) {
  const rows = useMemo(() => layoutSessions(sessions, pinnedIds), [sessions, pinnedIds]);
  const pending = pendingSessionId !== null || resyncing;
  const ready = phase === 'ready';
  const projectName = workspaceBasename(workspacePath);
  const canSwitchProject = ready && !projectDisabled && workspacePath.trim().length > 0;

  return (
    <aside className="app-sidebar" aria-label="Navigation, projects and sessions">
      {isTauri() && nativeMacTitlebar && (
        <div className="sidebar-titlebar" data-tauri-drag-region />
      )}
      <div className="sidebar-brand-row" data-tauri-drag-region>
        <button
          type="button"
          className="sidebar-brand"
          aria-label={brandHomeLabel()}
          title={`${BRAND_NAME} — Home`}
          disabled={!ready || locked}
          onClick={onOpenHome}
        >
          <img
            src="/app-icon.png"
            width={22}
            height={22}
            alt=""
            className="sidebar-brand-icon"
            draggable={false}
          />
          <span className="sidebar-brand-name">{BRAND_NAME}</span>
        </button>
      </div>
      <nav aria-label="Primary navigation" className="sidebar-nav">
        <div className="sidebar-primary-nav" role="group" aria-label="Views">
          <button
            type="button"
            className={`nav-item sidebar-nav-item${view === 'home' ? ' is-active' : ''}`}
            aria-current={view === 'home' ? 'page' : undefined}
            aria-keyshortcuts={ariaShortcuts?.toggleHome}
            disabled={!ready || locked}
            title={shortcutTitle('Home', hints.home)}
            onClick={onOpenHome}
          >
            <Home size={16} strokeWidth={1.7} aria-hidden="true" />
            <span>Home</span>
            {hints.home.length > 0 && <span className="nav-item-aside">{hints.home}</span>}
          </button>
          <button
            type="button"
            className={`nav-item sidebar-nav-item${view === 'search' ? ' is-active' : ''}`}
            aria-current={view === 'search' ? 'page' : undefined}
            aria-keyshortcuts={ariaShortcuts?.searchSessions}
            disabled={!ready || locked}
            title={shortcutTitle('Search sessions', hints.search)}
            onClick={onOpenSearch}
          >
            <Search size={16} strokeWidth={1.7} aria-hidden="true" />
            <span>Search sessions</span>
          </button>
          <button
            type="button"
            className="nav-item sidebar-nav-item new-session-item"
            aria-keyshortcuts={ariaShortcuts?.newSession}
            onClick={onNewSession}
            disabled={!ready || pending || locked}
            title={shortcutTitle(
              'New session',
              [hints.newSession, hints.newSessionAlt]
                .filter((hint) => hint.length > 0)
                .join(' or '),
            )}
          >
            <Plus size={16} strokeWidth={1.8} aria-hidden="true" />
            <span>New session</span>
            {hints.newSession.length > 0 && (
              <span className="nav-item-aside">{hints.newSession}</span>
            )}
          </button>
        </div>

        {ready && tabs.length > 0 && (
          <section className="sidebar-tabs" aria-label="Open tabs">
            <div className="sidebar-tabs-head">
              <span className="sidebar-section-label">Open tabs</span>
              <span className="sidebar-tabs-actions">
                <button
                  type="button"
                  className="sidebar-tabs-action"
                  aria-label="Duplicate tab"
                  title="Duplicate tab"
                  disabled={pending || locked}
                  onClick={onDuplicateTab}
                >
                  <Copy size={12} aria-hidden="true" />
                </button>
                <button
                  type="button"
                  className="sidebar-tabs-action"
                  aria-label="Reopen closed tab"
                  title={shortcutTitle('Reopen closed tab', hints.reopenClosedTab)}
                  disabled={!canReopenTab || pending || locked}
                  onClick={onReopenTab}
                >
                  <RotateCcw size={12} aria-hidden="true" />
                </button>
              </span>
            </div>
            <div className="sidebar-tabs-list" role="tablist" aria-label="Open tabs">
              {tabs.map((tab) => (
                <div
                  key={tab.id}
                  className={`sidebar-tab-row${tab.active ? ' is-active' : ''}${
                    tab.busy ? ' is-busy' : ''
                  }`}
                  onContextMenu={(event) => {
                    event.preventDefault();
                    event.stopPropagation();
                    const tabButton =
                      event.currentTarget.querySelector<HTMLElement>('.sidebar-tab') ??
                      event.currentTarget;
                    onOpenTabMenu?.(tab.id, tabButton, {
                      x: event.clientX,
                      y: event.clientY,
                    });
                  }}
                >
                  <button
                    type="button"
                    role="tab"
                    aria-selected={tab.active}
                    className="nav-item sidebar-tab"
                    data-tab-id={tab.id}
                    data-session-id={tab.sessionId}
                    data-unread={tab.unread ? 'true' : undefined}
                    title={tab.unread ? `${tab.title} · Unread` : tab.title}
                    disabled={pending || locked}
                    onClick={() => onSelectTab(tab.id)}
                    onKeyDown={(event) => {
                      if (
                        event.key === 'ContextMenu' ||
                        (event.shiftKey && event.key === 'F10')
                      ) {
                        event.preventDefault();
                        event.stopPropagation();
                        onOpenTabMenu?.(tab.id, event.currentTarget, pointFromElement(event.currentTarget));
                      }
                    }}
                  >
                    {tab.busy ? (
                      <Loader2 size={13} className="spin sidebar-tab-busy" aria-label="Turn running" />
                    ) : (
                      <MessageSquare size={13} aria-hidden="true" />
                    )}
                    {tab.unread && !tab.busy && (
                      <span
                        className="tab-unread-dot sidebar-tab-unread"
                        data-testid={`tab-unread-${tab.sessionId}`}
                        aria-label="Unread"
                        title="Unread"
                      />
                    )}
                    <span className="sidebar-tab-title">{tab.title}</span>
                  </button>
                  <button
                    type="button"
                    className="sidebar-tab-close"
                    aria-label={`Close ${tab.title}`}
                    title={shortcutTitle('Close tab', hints.closeTab)}
                    disabled={locked}
                    onClick={() => onCloseTab(tab.id)}
                  >
                    <X size={12} aria-hidden="true" />
                  </button>
                </div>
              ))}
            </div>
          </section>
        )}

        {ready && (
          <button
            type="button"
            className="project-switcher sidebar-project-switcher"
            aria-haspopup="menu"
            aria-expanded={projectMenuOpen}
            aria-controls={projectMenuOpen ? PROJECT_MENU_ID : undefined}
            aria-label={`Switch project. Current project: ${projectName}`}
            title={
              workspacePath
                ? `${workspacePath} — ${shortcutTitle('switch project', hints.projectSwitch)}`
                : 'No workspace'
            }
            disabled={!canSwitchProject}
            onClick={(event) => onOpenProjectMenu(event.currentTarget)}
            onContextMenu={(event) => {
              event.preventDefault();
              event.stopPropagation();
              onProjectContextMenu?.(event.currentTarget, {
                x: event.clientX,
                y: event.clientY,
              });
            }}
          >
            <Folder size={15} strokeWidth={1.7} aria-hidden="true" />
            <span className="project-switcher-name">{projectName}</span>
            <ChevronsUpDown size={13} aria-hidden="true" />
          </button>
        )}

        <div className="session-section-label" aria-hidden={rows.length === 0 ? 'true' : undefined}>
          Session
        </div>
        <div className="session-list" aria-label="Current project sessions">
          {rows.length === 0 ? (
            <p className="sidebar-empty">
              {ready
                ? 'No sessions yet.'
                : phase === 'setup'
                  ? 'No sessions yet.'
                  : 'Reading sessions…'}
            </p>
          ) : (
            rows.map((row) => {
              const active = view === 'workbench' && row.session.id === activeSessionId;
              const loading = row.session.id === pendingSessionId;
              const title = sessionTitle(row.session);
              const menuOpen = sessionMenuId === row.session.id;
              const pinned = !row.isChild && pinnedIds.includes(row.session.id);
              const muted = mutedIds.includes(row.session.id);
              const unread = !row.isChild && unreadIds.includes(row.session.id) && !muted;
              const running = row.session.id === runningSessionId;
              return (
                <div
                  key={row.session.id}
                  className={`session-row-wrap${menuOpen ? ' is-menu-open' : ''}`}
                  onContextMenu={(event) => {
                    event.preventDefault();
                    event.stopPropagation();
                    const rowButton =
                      event.currentTarget.querySelector<HTMLElement>('.session-row') ??
                      event.currentTarget;
                    onOpenSessionMenu(row.session.id, rowButton, {
                      x: event.clientX,
                      y: event.clientY,
                    });
                  }}
                >
                  <button
                    type="button"
                    className={`nav-item session-row${active ? ' is-active' : ''}${
                      row.isChild ? ' is-child' : ''
                    }${loading ? ' is-loading' : ''}${unread ? ' is-unread' : ''}${
                      muted ? ' is-muted' : ''
                    }${running ? ' is-running' : ''}`}
                    aria-current={active ? 'true' : undefined}
                    data-unread={unread ? 'true' : undefined}
                    data-muted={muted ? 'true' : undefined}
                    data-running={running ? 'true' : undefined}
                    title={`${title}${pinned ? ' · Pinned' : ''}${unread ? ' · Unread' : ''}${
                      muted ? ' · Muted' : ''
                    }${running ? ' · Running' : ''} — ${
                      loading ? 'Opening…' : sessionMeta(row.session)
                    }`}
                    disabled={!ready || pending || locked}
                    onClick={() => onSelectSession(row.session.id)}
                    onKeyDown={(event) => {
                      if (
                        event.key === 'ContextMenu' ||
                        (event.shiftKey && event.key === 'F10')
                      ) {
                        event.preventDefault();
                        event.stopPropagation();
                        onOpenSessionMenu(row.session.id, event.currentTarget, pointFromElement(event.currentTarget));
                      }
                    }}
                  >
                    <span className="session-row-icon" aria-hidden="true">
                      {loading ? (
                        <Loader2 size={14} className="spin" />
                      ) : row.isChild ? (
                        <CornerDownRight size={14} />
                      ) : (
                        <MessageSquare size={14} />
                      )}
                    </span>
                    {running && !loading && (
                      <span
                        className="session-row-running"
                        data-testid={`session-running-${row.session.id}`}
                        title="Turn running"
                      >
                        <Loader2 size={12} className="spin" aria-hidden="true" />
                        <span className="sr-only">Running</span>
                      </span>
                    )}
                    {unread && (
                      <span
                        className="session-row-unread-dot"
                        data-testid={`session-unread-dot-${row.session.id}`}
                        aria-hidden="true"
                      />
                    )}
                    <span className="session-row-title">{title}</span>
                    {pinned && (
                      <span className="session-row-pin" aria-hidden="true" title="Pinned">
                        <Pin size={11} strokeWidth={1.8} />
                      </span>
                    )}
                    {muted && (
                      <span
                        className="session-row-muted"
                        data-testid={`session-muted-icon-${row.session.id}`}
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
                    disabled={!ready || pending || locked}
                    onClick={(event) => {
                      event.stopPropagation();
                      onOpenSessionMenu(row.session.id, event.currentTarget);
                    }}
                  >
                    <MoreHorizontal size={14} aria-hidden="true" />
                  </button>
                </div>
              );
            })
          )}
        </div>
      </nav>
      <div className="sidebar-footer">
        <button
          type="button"
          className={`nav-item sidebar-nav-item sidebar-settings-button${
            view === 'settings' ? ' is-active' : ''
          }`}
          aria-label="Settings"
          aria-current={view === 'settings' ? 'page' : undefined}
          aria-keyshortcuts={ariaShortcuts?.openSettings}
          title={shortcutTitle('Settings', hints.settings)}
          disabled={phase === 'loading' || locked || !onOpenSettings}
          onClick={onOpenSettings}
          data-settings-footer
        >
          <SettingsIcon size={15} strokeWidth={1.7} aria-hidden="true" />
          <span>Settings</span>
          {hints.settings.length > 0 && <span className="nav-item-aside">{hints.settings}</span>}
        </button>
      </div>
    </aside>
  );
}

/** Memoized: streaming transcript deltas do not change sessions/selection. */
export const Sidebar = memo(SidebarImpl);
Sidebar.displayName = 'Sidebar';
