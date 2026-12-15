// Template Codex Dark sidebar, OpenCode-style navigation: brand, primary nav
// (Home · Search sessions · New session with shortcut hints + active states),
// a compact current-project switcher, a scrollable single-line session list
// (subagent children nested) for the current workspace, and a quiet Settings +
// version footer. The inline session-search field is gone: global search lives
// in the dedicated Search sessions view (mod+shift+f).
//
// Row metadata (mode/time) lives in the row tooltip rather than a second line.
// macOS gets a drag spacer for the overlay titlebar.
import { memo, useMemo } from 'react';
import {
  ChevronsUpDown,
  CornerDownRight,
  Folder,
  Home,
  Loader2,
  MessageSquare,
  MoreHorizontal,
  Plus,
  Search,
  Settings as SettingsIcon,
} from 'lucide-react';
import type { SessionDto } from '../contract';
import { layoutSessions, sessionTitle } from '../lib/sessions';
import {
  sessionMeta,
  shortcutHints,
  workspaceBasename,
  type AppView,
} from '../lib/view';
import { versionLabel } from '../lib/update';
import { isTauri } from '../lib/tauri';
import { PROJECT_MENU_ID } from './ProjectMenu';
import { SESSION_MENU_ID } from './SessionMenu';

export type ShellPhase = 'loading' | 'setup' | 'ready';

const nativeMacTitlebar = typeof navigator !== 'undefined' && /Mac/.test(navigator.platform);
const hints = shortcutHints(
  typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent),
);

function SidebarImpl({
  view,
  phase,
  sessions,
  activeSessionId,
  workspacePath,
  pendingSessionId,
  resyncing,
  locked,
  appVersion,
  projectMenuOpen,
  projectDisabled,
  onOpenHome,
  onOpenSearch,
  onNewSession,
  onSelectSession,
  onOpenProjectMenu,
  onOpenSettings,
  sessionMenuId,
  onOpenSessionMenu,
}: {
  view: AppView;
  phase: ShellPhase;
  sessions: readonly SessionDto[];
  activeSessionId: string | null;
  workspacePath: string;
  pendingSessionId: string | null;
  resyncing: boolean;
  /** True while an update is installing; navigation/conflicting actions lock. */
  locked: boolean;
  appVersion: string | null;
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
  onOpenSettings: () => void;
  /** Session whose row action menu is open (null when closed). */
  sessionMenuId: string | null;
  /** Open the row action menu (Rename / Fork / Delete) anchored to its ⋯ button. */
  onOpenSessionMenu: (sessionId: string, anchor: HTMLElement) => void;
}) {
  const rows = useMemo(() => layoutSessions(sessions), [sessions]);
  const pending = pendingSessionId !== null || resyncing;
  const ready = phase === 'ready';
  const versionText = versionLabel(appVersion);
  const projectName = workspaceBasename(workspacePath);
  const canSwitchProject = ready && !projectDisabled && workspacePath.trim().length > 0;

  return (
    <aside className="app-sidebar" aria-label="Navigation, projects and sessions">
      {isTauri() && nativeMacTitlebar && (
        <div className="sidebar-titlebar" data-tauri-drag-region />
      )}
      <div className="app-brand" data-tauri-drag-region>
        <img src="/app-icon.png" width={23} height={23} alt="" />
        <span>TruongCode</span>
      </div>

      <nav aria-label="Primary navigation" className="sidebar-nav">
        <div className="sidebar-primary-nav" role="group" aria-label="Views">
          <button
            type="button"
            className={`nav-item sidebar-nav-item${view === 'home' ? ' is-active' : ''}`}
            aria-current={view === 'home' ? 'page' : undefined}
            aria-keyshortcuts="Meta+B Control+B"
            disabled={!ready || locked}
            title={`Home (${hints.home})`}
            onClick={onOpenHome}
          >
            <Home size={16} strokeWidth={1.7} aria-hidden="true" />
            <span>Home</span>
            <span className="nav-item-aside">{hints.home}</span>
          </button>
          <button
            type="button"
            className={`nav-item sidebar-nav-item${view === 'search' ? ' is-active' : ''}`}
            aria-current={view === 'search' ? 'page' : undefined}
            aria-keyshortcuts="Meta+Shift+F Control+Shift+F"
            disabled={!ready || locked}
            title={`Search sessions (${hints.search})`}
            onClick={onOpenSearch}
          >
            <Search size={16} strokeWidth={1.7} aria-hidden="true" />
            <span>Search sessions</span>
            <span className="nav-item-aside">{hints.search}</span>
          </button>
          <button
            type="button"
            className="nav-item sidebar-nav-item new-session-item"
            aria-keyshortcuts="Meta+T Meta+N Control+T Control+N"
            onClick={onNewSession}
            disabled={!ready || pending || locked}
            title={`New session (${hints.newSession} or ${hints.newSession.replace('T', 'N')})`}
          >
            <Plus size={16} strokeWidth={1.8} aria-hidden="true" />
            <span>New session</span>
            <span className="nav-item-aside">{hints.newSession}</span>
          </button>
        </div>

        {ready && (
          <button
            type="button"
            className="project-switcher sidebar-project-switcher"
            aria-haspopup="menu"
            aria-expanded={projectMenuOpen}
            aria-controls={projectMenuOpen ? PROJECT_MENU_ID : undefined}
            aria-label={`Switch project. Current project: ${projectName}`}
            title={workspacePath ? `${workspacePath} — switch project (${hints.projectSwitch})` : 'No workspace'}
            disabled={!canSwitchProject}
            onClick={(event) => onOpenProjectMenu(event.currentTarget)}
          >
            <Folder size={15} strokeWidth={1.7} aria-hidden="true" />
            <span className="project-switcher-name">{projectName}</span>
            <ChevronsUpDown size={13} aria-hidden="true" />
          </button>
        )}

        <div className="session-list" aria-label="Current project sessions">
          {rows.length === 0 ? (
            <p className="sidebar-empty">
              {ready
                ? 'No sessions yet. Send a prompt to start the first thread.'
                : phase === 'setup'
                  ? 'Sessions appear once you connect a provider.'
                  : 'Reading sessions…'}
            </p>
          ) : (
            rows.map((row) => {
              const active = row.session.id === activeSessionId;
              const loading = row.session.id === pendingSessionId;
              const title = sessionTitle(row.session);
              const menuOpen = sessionMenuId === row.session.id;
              return (
                <div
                  key={row.session.id}
                  className={`session-row-wrap${menuOpen ? ' is-menu-open' : ''}`}
                >
                  <button
                    type="button"
                    className={`nav-item session-row${active ? ' is-active' : ''}${
                      row.isChild ? ' is-child' : ''
                    }${loading ? ' is-loading' : ''}`}
                    aria-current={active ? 'true' : undefined}
                    title={`${title} — ${loading ? 'Opening…' : sessionMeta(row.session)}`}
                    disabled={!ready || pending || locked}
                    onClick={() => onSelectSession(row.session.id)}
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
                    <span className="session-row-title">{title}</span>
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

        <div className="sidebar-footer">
          <button
            type="button"
            className={`nav-item${view === 'settings' ? ' is-active' : ''}`}
            aria-current={view === 'settings' ? 'page' : undefined}
            aria-keyshortcuts="Meta+, Control+,"
            disabled={locked && view !== 'settings'}
            title={`Settings (${hints.settings})`}
            onClick={onOpenSettings}
          >
            <SettingsIcon size={16} strokeWidth={1.6} aria-hidden="true" />
            <span>Settings</span>
            {versionText && <span className="nav-item-aside">{versionText}</span>}
          </button>
        </div>
      </nav>
    </aside>
  );
}

/** Memoized: streaming transcript deltas do not change sessions/selection. */
export const Sidebar = memo(SidebarImpl);
Sidebar.displayName = 'Sidebar';
