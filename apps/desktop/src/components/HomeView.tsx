// OpenCode-style Home view: a quiet two-column overview on one surface — the
// used Projects list on the left and recent top-level sessions across every
// project on the right (grouped Today / Older) — with a global search field at
// the top and a New session action at the top-right. No cards or dashboards:
// rows are quiet, hoverable, keyboard-accessible buttons.
import { useMemo, useState } from 'react';
import type { FormEvent } from 'react';
import { Folder, FolderOpen, Plus, Search } from 'lucide-react';
import type { HomeOverview } from '../contract';
import { groupSessionRecents } from '../lib/home';
import { sameProjectPath } from '../lib/projects';
import { projectMenuMeta, projectSessionLabel } from '../lib/projects';
import { SessionResultRow } from './SessionResultRow';
import { Spinner } from './ui';

export function HomeView({
  overview,
  loading,
  error,
  currentWorkspacePath,
  pendingSessionId,
  projectDisabled,
  newSessionShortcut,
  searchShortcut,
  onCreateSession,
  onOpenProject,
  onOpenFolder,
  onOpenSession,
  onSearch,
  onRetry,
}: {
  overview: HomeOverview | null;
  loading: boolean;
  error: string | null;
  currentWorkspacePath: string;
  pendingSessionId: string | null;
  projectDisabled: boolean;
  newSessionShortcut: string;
  searchShortcut: string;
  onCreateSession: () => void;
  onOpenProject: (path: string) => void;
  onOpenFolder: () => void;
  onOpenSession: (sessionId: string) => void;
  /** Open the dedicated Search sessions view with this query. */
  onSearch: (query: string) => void;
  onRetry: () => void;
}) {
  const [query, setQuery] = useState('');
  const [now] = useState(() => Date.now());
  const projects = overview?.projects ?? [];
  const sessions = overview?.sessions ?? [];
  const current = currentWorkspacePath.trim().length > 0 ? currentWorkspacePath : (overview?.workspace_path ?? '');
  const groups = useMemo(
    () => groupSessionRecents(sessions, now).filter((group) => group.sessions.length > 0),
    [sessions, now],
  );
  const initialLoading = loading && overview === null;

  function submitSearch(event: FormEvent<HTMLFormElement>) {
    event.preventDefault();
    onSearch(query);
  }

  return (
    <div className="content-viewport home-viewport">
      <div className="view-content home-content">
        <div className="home-head">
          <h1 className="home-title">Home</h1>
          <button
            type="button"
            className="button button-primary home-new"
            onClick={onCreateSession}
            title={`New session (${newSessionShortcut})`}
          >
            <Plus size={14} aria-hidden="true" />
            New session
          </button>
        </div>

        <form className="home-search" role="search" onSubmit={submitSearch}>
          <Search size={15} className="home-search-icon" aria-hidden="true" />
          <input
            type="search"
            className="home-search-input"
            placeholder="Search sessions…"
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
          {query.length > 0 ? (
            <button
              type="button"
              className="home-search-submit"
              onClick={() => onSearch(query)}
              title="Search all sessions"
            >
              Search
            </button>
          ) : (
            <kbd className="home-search-kbd" aria-hidden="true">
              {searchShortcut}
            </kbd>
          )}
        </form>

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
            <span>Loading projects and recent sessions…</span>
          </div>
        ) : (
          <div className="home-columns">
            <section className="home-projects" aria-labelledby="home-projects-title">
              <h2 id="home-projects-title" className="home-section-title">
                Projects
              </h2>
              {projects.length === 0 ? (
                <p className="home-empty">
                  No projects yet. Open a folder to start your first workspace.
                </p>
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
                          disabled={projectDisabled}
                          title={project.path}
                          aria-current={isCurrent ? 'true' : undefined}
                        >
                          <span className="home-project-icon" aria-hidden="true">
                            <Folder size={15} strokeWidth={1.7} />
                          </span>
                          <span className="home-project-copy">
                            <span className="home-project-name-row">
                              <span className="home-project-name">{project.name}</span>
                              {isCurrent && <span className="home-project-current">Current</span>}
                            </span>
                            <span className="home-project-path mono">{project.path}</span>
                          </span>
                          <span className="home-project-count">
                            {project.session_count > 0
                              ? projectMenuMeta(
                                  { sessionCount: project.session_count, updatedAt: project.updated_at },
                                  now,
                                )
                              : projectSessionLabel(project.session_count)}
                          </span>
                        </button>
                      </li>
                    );
                  })}
                </ul>
              )}
              <button
                type="button"
                className="home-project-row home-open-folder"
                onClick={onOpenFolder}
                disabled={projectDisabled}
              >
                <span className="home-project-icon" aria-hidden="true">
                  <FolderOpen size={15} strokeWidth={1.7} />
                </span>
                <span className="home-project-copy">
                  <span className="home-project-name">Open folder…</span>
                </span>
              </button>
            </section>

            <section className="home-recents" aria-labelledby="home-recents-title">
              <h2 id="home-recents-title" className="home-section-title">
                Recent sessions
              </h2>
              {sessions.length === 0 ? (
                <p className="home-empty">
                  No sessions yet. Start a thread and it will show up here.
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
                          onOpen={onOpenSession}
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
