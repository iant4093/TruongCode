// OpenCode-style Home (T8): no page heading or top bar — two quiet columns in
// the rounded main panel. Left: plain Projects rows (icon + name, quiet
// current marker), a small open-folder icon beside the heading, then Settings
// and Help links. Right: the sessions search field + New session at the top,
// followed by Today / Older recents (title + muted project inline; the
// relative time stays in the tooltip). Search submits to the Search view.
import { useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import { CircleHelp, ExternalLink, Folder, FolderOpen, Plus, Search, Settings as SettingsIcon } from 'lucide-react';
import type { HomeOverview, HomeSession, ProjectDto } from '../contract';
import { groupSessionRecents } from '../lib/home';
import { sameProjectPath } from '../lib/projects';
import { excludeArchived, excludeHidden } from '../lib/sessionState';
import { openExternalUrl } from '../lib/tauri';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { pointFromElement } from '../lib/fieldEdit';
import { SessionResultRow } from './SessionResultRow';
import { Spinner } from './ui';

/** Row identity passed to the project context menu (Home project list rows). */
export type HomeProject = Pick<ProjectDto, 'name' | 'path'>;

/** Repo README — allowed by the existing shell:allow-open GitHub scope. */
const HELP_URL = 'https://github.com/iant4093/TruongCode/blob/main/README.md';

export function HomeView({
  overview,
  loading,
  error,
  currentWorkspacePath,
  pendingSessionId,
  projectDisabled,
  newSessionShortcut,
  onCreateSession,
  onOpenProject,
  onOpenFolder,
  onOpenSession,
  onSearch,
  onRetry,
  onOpenSettings,
  pinnedIds = [],
  archivedIds = [],
  unreadIds = [],
  mutedIds = [],
  hiddenIds = [],
  pendingDeletedIds = [],
  onOpenSessionMenu,
  onProjectMenu,
}: {
  overview: HomeOverview | null;
  loading: boolean;
  error: string | null;
  currentWorkspacePath: string;
  pendingSessionId: string | null;
  projectDisabled: boolean;
  newSessionShortcut: string;
  /** Kept for shell compatibility; the search field no longer shows a kbd hint. */
  searchShortcut?: string;
  onCreateSession: () => void;
  onOpenProject: (path: string) => void;
  onOpenFolder: () => void;
  onOpenSession: (sessionId: string) => void;
  /** Open the dedicated Search sessions view with this query. */
  onSearch: (query: string) => void;
  onRetry: () => void;
  /** Open Settings (moved from the sidebar footer into Home's Projects column). */
  onOpenSettings: () => void;
  /** Pinned session ids (T20): pinned threads sort first in Today/Older. */
  pinnedIds?: readonly string[];
  /** Archived session ids (T20): hidden from Home recents. */
  archivedIds?: readonly string[];
  /** T31: unread marks; muted rows hide the unread dot. */
  unreadIds?: readonly string[];
  /** T31: muted ids (BellOff marker). */
  mutedIds?: readonly string[];
  /** T31: hidden ids — omitted from Home recents (Search → Show hidden restores). */
  hiddenIds?: readonly string[];
  /** T31: pending-delete ids — optimistically hidden until the undo window ends. */
  pendingDeletedIds?: readonly string[];
  /** T27: open the session actions menu at the right-click pointer. */
  onOpenSessionMenu?: (session: HomeSession, anchor: HTMLElement, point: ContextMenuPoint) => void;
  /** T27: open the project row context menu at the right-click pointer. */
  onProjectMenu?: (project: HomeProject, anchor: HTMLElement, point: ContextMenuPoint) => void;
}) {
  const [query, setQuery] = useState('');
  const [now] = useState(() => Date.now());
  const projects = overview?.projects ?? [];
  const allSessions = overview?.sessions ?? [];
  const sessions = useMemo(() => {
    const pending = new Set(pendingDeletedIds);
    return excludeHidden(excludeArchived(allSessions, archivedIds), hiddenIds).filter(
      (session) => !pending.has(session.id),
    );
  }, [allSessions, archivedIds, hiddenIds, pendingDeletedIds]);
  const allPending =
    allSessions.length > 0 && allSessions.every((session) => pendingDeletedIds.includes(session.id));
  const allHidden =
    allSessions.length > 0 && allSessions.every((session) => hiddenIds.includes(session.id));
  const allArchived =
    allSessions.length > 0 && allSessions.every((session) => archivedIds.includes(session.id));
  const current =
    currentWorkspacePath.trim().length > 0 ? currentWorkspacePath : (overview?.workspace_path ?? '');
  const groups = useMemo(
    () =>
      groupSessionRecents(sessions, now, 8, pinnedIds).filter((group) => group.sessions.length > 0),
    [sessions, now, pinnedIds],
  );
  const initialLoading = loading && overview === null;

  function submitSearch(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    onSearch(query);
  }

  return (
    <div className="content-viewport home-viewport">
      <div className="view-content home-content">
        {error !== null && (
          <div className="home-error error-banner" role="alert">
            <span>Could not load Home: {error}</span>
            <button type="button" className="button button-quiet home-retry" onClick={onRetry}>
              Retry
            </button>
          </div>
        )}

        {initialLoading ? (
          <div className="home-loading" role="status">
            <Spinner size={15} />
            <span>Loading…</span>
          </div>
        ) : (
          <div className="home-columns">
            <aside className="home-projects" aria-labelledby="home-projects-title">
              <div className="home-section-head">
                <h2 id="home-projects-title" className="home-section-title">
                  Projects
                </h2>
                <button
                  type="button"
                  className="icon-button home-add-project"
                  onClick={onOpenFolder}
                  disabled={projectDisabled}
                  aria-label="Open folder…"
                  title="Open a folder as a project…"
                >
                  <FolderOpen size={15} strokeWidth={1.7} aria-hidden="true" />
                </button>
              </div>
              {projects.length === 0 ? (
                <p className="home-empty">No projects yet.</p>
              ) : (
                <ul className="home-project-list">
                  {projects.map((project) => {
                    const isCurrent = sameProjectPath(project.path, current);
                    return (
                      <li key={project.path}>
                        <button
                          type="button"
                          className={`home-project-row${isCurrent ? ' is-current' : ''}`}
                          onClick={() => onOpenProject(project.path)}
                          onContextMenu={
                            onProjectMenu
                              ? (event) => {
                                  event.preventDefault();
                                  event.stopPropagation();
                                  onProjectMenu(
                                    { name: project.name, path: project.path },
                                    event.currentTarget,
                                    { x: event.clientX, y: event.clientY },
                                  );
                                }
                              : undefined
                          }
                          onKeyDown={(event) => {
                            if (
                              onProjectMenu &&
                              (event.key === 'ContextMenu' ||
                                (event.shiftKey && event.key === 'F10'))
                            ) {
                              event.preventDefault();
                              event.stopPropagation();
                              onProjectMenu(
                                { name: project.name, path: project.path },
                                event.currentTarget,
                                pointFromElement(event.currentTarget),
                              );
                            }
                          }}
                          disabled={projectDisabled}
                          title={`${project.path} · ${project.session_count} session${
                            project.session_count === 1 ? '' : 's'
                          }`}
                          aria-current={isCurrent ? 'true' : undefined}
                        >
                          <span className="home-project-icon" aria-hidden="true">
                            <Folder size={14} strokeWidth={1.7} />
                          </span>
                          <span className="home-project-name">{project.name}</span>
                          {isCurrent && <span className="home-project-current">Current</span>}
                        </button>
                      </li>
                    );
                  })}
                </ul>
              )}
              <div className="home-links" role="group" aria-label="Application">
                <button type="button" className="home-link-row" onClick={onOpenSettings}>
                  <SettingsIcon size={15} strokeWidth={1.7} aria-hidden="true" />
                  <span>Settings</span>
                </button>
                <button
                  type="button"
                  className="home-link-row"
                  onClick={() => void openExternalUrl(HELP_URL)}
                  title="Open the TruongCode README on GitHub"
                >
                  <CircleHelp size={15} strokeWidth={1.7} aria-hidden="true" />
                  <span>Help</span>
                  <ExternalLink size={11} aria-hidden="true" className="home-link-external" />
                </button>
              </div>
            </aside>

            <section className="home-recents" aria-labelledby="home-recents-title">
              <div className="home-recents-head">
                <form className="home-search" role="search" onSubmit={submitSearch}>
                  <Search size={15} className="home-search-icon" aria-hidden="true" />
                  <input
                    type="search"
                    className="home-search-input"
                    placeholder="Search sessions"
                    aria-label="Search sessions"
                    value={query}
                    onChange={(event) => setQuery(event.target.value)}
                    onKeyDown={(event) => {
                      if (event.key === 'Escape' && query.length > 0) {
                        event.preventDefault();
                        event.stopPropagation();
                        setQuery('');
                      }
                    }}
                    autoComplete="off"
                    spellCheck={false}
                    enterKeyHint="search"
                  />
                  {query.length > 0 && (
                    <button
                      type="button"
                      className="home-search-submit"
                      onClick={() => onSearch(query)}
                      title="Search all sessions"
                    >
                      Search
                    </button>
                  )}
                </form>
                <button
                  type="button"
                  className="home-new"
                  onClick={onCreateSession}
                  disabled={projectDisabled}
                  title={newSessionShortcut ? `New session (${newSessionShortcut})` : 'New session'}
                >
                  <Plus size={14} aria-hidden="true" />
                  New session
                </button>
              </div>
              <h2 id="home-recents-title" className="sr-only">
                Recent sessions
              </h2>
              {allSessions.length === 0 || allPending ? (
                <p className="home-empty">No sessions yet.</p>
              ) : sessions.length === 0 ? (
                <p className="home-empty">
                  {allHidden
                    ? 'All sessions hidden. Restore them in Search.'
                    : allArchived
                      ? 'All sessions archived.'
                      : 'No sessions.'}
                </p>
              ) : groups.length === 0 ? (
                <p className="home-empty">No recent sessions.</p>
              ) : (
                groups.map((group) => (
                  <div className="home-group" key={group.key}>
                    <div className="home-group-label">{group.label}</div>
                    <div className="home-group-rows">
                      {group.sessions.map((session) => (
                        <SessionResultRow
                          key={session.id}
                          session={session}
                          now={now}
                          loading={pendingSessionId === session.id}
                          pinned={pinnedIds.includes(session.id)}
                          unread={
                            unreadIds.includes(session.id) && !mutedIds.includes(session.id)
                          }
                          muted={mutedIds.includes(session.id)}
                          onOpen={onOpenSession}
                          onOpenMenu={onOpenSessionMenu}
                        />
                      ))}
                    </div>
                  </div>
                ))
              )}
            </section>
          </div>
        )}
      </div>
    </div>
  );
}
