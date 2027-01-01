// OpenCode-style Home (T8): no page heading or top bar — two quiet columns in
// the rounded main panel. Left: plain Projects rows (icon + name, quiet
// current marker), a small open-folder icon beside the heading. Right: the
// sessions search field + New session at the top,
// followed by Today / Older recents (title + muted project inline; the
// relative time stays in the tooltip). Search submits to the Search view.
import { ProjectIcon } from './ProjectIcon';
import { useMemo, useState } from 'react';
import { FileUp, FolderOpen, Plus } from 'lucide-react';
import type { HomeBoard } from '../lib/homeQuick';
import { HomeSearch } from './HomeSearch';
import type { HomeOverview, HomeSession, ProjectDto } from '../contract';
import { groupSessionRecents, hasOlderSessions } from '../lib/home';
import { projectActivityLabel, type HomeProjectActivity } from '../lib/homeUnread';
import { RESULT_KEYS, resultFieldBlocked, useResultKeys } from '../lib/sessionResultKeys';
import { searchProjectOptions } from '../lib/search';
import { namedProjects, type ProjectNames } from '../lib/projectNames';
import { sameProjectPath } from '../lib/projects';
import { excludeArchived, excludeHidden } from '../lib/sessionState';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { pointFromElement } from '../lib/fieldEdit';
import type { ShortcutAria } from '../lib/view';
import { SessionResultRow, type BackgroundOpen } from './SessionResultRow';
import type { EffectiveKeymap } from '../lib/keymap';
import { Spinner } from './ui';

/** Row identity passed to the project context menu (Home project list rows). */
export type HomeProject = Pick<ProjectDto, 'name' | 'path'> & { activity?: HomeProjectActivity };

export function HomeView({
  pickerKeymap,
  overview,
  projectNames,
  loading,
  error,
  currentWorkspacePath,
  pendingSessionId,
  projectDisabled,
  switchBlocked,
  newSessionShortcut,
  ariaShortcuts,
  onCreateSession,
  onImportSession,
  onOpenProject,
  onOpenFolder,
  onOpenSession,
  onBackground,
  onSearch,
  quickBoard,
  onPickTitle,
  onRetry,
  pinnedIds = [],
  archivedIds = [],
  unreadIds = [],
  mutedIds = [],
  runningSessionId = null,
  runningSessionIds = [],
  hiddenIds = [],
  pendingDeletedIds = [],
  onOpenSessionMenu,
  onProjectMenu,
  recentActivity,
}: {
  pickerKeymap?: EffectiveKeymap;
  overview: HomeOverview | null;
  projectNames?: ProjectNames;
  loading: boolean;
  error: string | null;
  currentWorkspacePath: string;
  pendingSessionId: string | null;
  projectDisabled: boolean;
  switchBlocked?: string;
  newSessionShortcut: string;
  /** T50: effective `aria-keyshortcuts` per editable action (unbound omitted). */
  ariaShortcuts?: ShortcutAria;
  /** Kept for shell compatibility; the search field no longer shows a kbd hint. */
  searchShortcut?: string;
  onCreateSession: () => void;
  onOpenProject: (path: string) => void;
  onOpenFolder: () => void;
  onOpenSession: (sessionId: string) => void;
  onBackground?: BackgroundOpen;
  /** Open the dedicated Search sessions view with this query. */
  onSearch: (query: string) => void;
  quickBoard?: HomeBoard;
  onPickTitle?: (row: HomeSession) => void;
  onRetry: () => void;
  /** T58: pick a session JSON export and import it as a new thread. */
  onImportSession: () => void;
  /** Pinned session ids (T20): pinned threads sort first in Today/Older. */
  pinnedIds?: readonly string[];
  /** Archived session ids (T20): hidden from Home recents. */
  archivedIds?: readonly string[];
  /** T31: unread marks; muted rows hide the unread dot. */
  unreadIds?: readonly string[];
  /** T31: muted ids (BellOff marker). */
  mutedIds?: readonly string[];
  /** T56: legacy single running session id (spinner marker). */
  runningSessionId?: string | null;
  /** T70: every running session id (multiple concurrent turns). */
  runningSessionIds?: readonly string[];
  /** T31: hidden ids — omitted from Home recents (Search → Show hidden restores). */
  hiddenIds?: readonly string[];
  /** T31: pending-delete ids — optimistically hidden until the undo window ends. */
  pendingDeletedIds?: readonly string[];
  /** T27: open the session actions menu at the right-click pointer. */
  onOpenSessionMenu?: (session: HomeSession, anchor: HTMLElement, point: ContextMenuPoint) => void;
  /** Only rows actually displayed on this page contribute to the summary. */
  recentActivity?: (rows: readonly HomeSession[]) => ReadonlyMap<string, HomeProjectActivity>;
  /** T27: open the project row context menu at the right-click pointer. */
  onProjectMenu?: (project: HomeProject, anchor: HTMLElement, point: ContextMenuPoint, query: string) => void;
}) {
  const [query, setQuery] = useState('');
  const [now] = useState(() => Date.now());
  const runningIdSet = new Set(
    runningSessionIds.length > 0
      ? runningSessionIds
      : runningSessionId !== null
        ? [runningSessionId]
        : [],
  );
  const projects = overview?.projects ?? [];
  const { projectLabels, visibleNames } = useMemo(() => {
    const named = namedProjects(overview?.projects ?? [], projectNames);
    return {
      projectLabels: searchProjectOptions(named),
      visibleNames: new Map(named.map(({ path, name }) => [path, name])),
    };
  }, [overview?.projects, projectNames]);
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
  const byProject = useMemo(() => recentActivity?.(groups.flatMap((group) => group.sessions)),
    [recentActivity, groups]);
  const resultKeys = useResultKeys();
  const limited = hasOlderSessions(projects);
  const browse = limited || sessions.length > groups.reduce((n, group) => n + group.sessions.length, 0) ||
    (!sessions.length && !!allSessions.length && !allPending);
  const browseDisabled = projectDisabled || pendingSessionId !== null || loading || !!error;
  const hasResults = (browse && !browseDisabled) ||
    groups.some(({ sessions }) => sessions.some((row) => row.id !== pendingSessionId));
  const initialLoading = loading && overview === null;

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
                <ul className="home-project-list" {...resultKeys}>
                  {projects.map((project) => {
                    const alias = projectNames?.get(project.path);
                    const isCurrent = sameProjectPath(project.path, current);
                    const activity = byProject?.get(project.path);
                    const status = activity && projectActivityLabel(activity);
                    const blocked = !isCurrent && switchBlocked;
                    const target: HomeProject = { name: project.name, path: project.path, ...(activity && { activity }) };
                    return (
                      <li key={project.path}>
                        <button
                          type="button"
                          className={`home-project-row${isCurrent ? ' is-current' : ''}`}
                          data-result-item=""
                          data-project-path={project.path}
                          aria-keyshortcuts={RESULT_KEYS}
                          aria-disabled={blocked ? true : undefined}
                          aria-description={blocked || undefined}
                          onClick={() => { if (!blocked) onOpenProject(project.path); }}
                          onContextMenu={
                            onProjectMenu
                              ? (event) => {
                                  event.preventDefault();
                                  event.stopPropagation();
                                  onProjectMenu(
                                    target,
                                    event.currentTarget,
                                    { x: event.clientX, y: event.clientY },
                                    query,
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
                                target,
                                event.currentTarget,
                                pointFromElement(event.currentTarget),
                                query,
                              );
                            }
                          }}
                          disabled={projectDisabled}
                          title={`${project.path} · ${project.session_count} session${
                            project.session_count === 1 ? '' : 's'
                          }${status ? ' · ' + status : ''}${blocked ? ' · ' + blocked : ''}`}
                          aria-current={isCurrent ? 'true' : undefined}
                        >
                          <span className="home-project-icon" aria-hidden="true">
                            {activity ? (
                              <span className="home-project-unread"
                                data-status={activity.waiting ? 'waiting' : activity.failed ? 'failed' : 'unread'}>
                                {activity.unread || '!'}
                              </span>
                            ) : <ProjectIcon path={project.path} size={14} />}
                          </span>
                          {alias || (projectLabels.get(project.path) === project.path && project.name !== project.path) ? (
                            <span className="home-project-copy">
                              <span className="home-project-name">{alias ?? project.name}</span>
                              <span className="home-project-path">{project.path}</span>
                            </span>
                          ) : <span className="home-project-name">{project.name}</span>}
                          {status && <span className="sr-only">{status}</span>}
                          {isCurrent && <span className="home-project-current">Current</span>}
                        </button>
                      </li>
                    );
                  })}
                </ul>
              )}
            </aside>

            <section className="home-recents" aria-labelledby="home-recents-title" {...resultKeys}>
              <div className="home-recents-head">
                <HomeSearch
                  pickerKeymap={pickerKeymap}
                  query={query}
                  onQuery={setQuery}
                  onSearch={onSearch}
                  onPick={onPickTitle}
                  onBackground={onBackground}
                  overview={overview}
                  board={!loading && !error && !projectDisabled && !pendingSessionId ? quickBoard : undefined}
                  sessions={sessions}
                  pinnedIds={pinnedIds}
                  labels={projectLabels}
                  visibleNames={visibleNames}
                  hasResults={hasResults}
                />
                <button
                  type="button"
                  className="home-new"
                  onClick={onCreateSession}
                  disabled={projectDisabled}
                  aria-keyshortcuts={ariaShortcuts?.newSession}
                  title={newSessionShortcut ? `New session (${newSessionShortcut})` : 'New session'}
                >
                  <Plus size={14} aria-hidden="true" />
                  New session
                </button>
                <button
                  type="button"
                  className="home-new"
                  onClick={onImportSession}
                  disabled={projectDisabled}
                  aria-label="Import session JSON"
                  title="Import a session JSON export as a new thread"
                >
                  <FileUp size={14} aria-hidden="true" />
                  Import
                </button>
              </div>
              <h2 id="home-recents-title" className="sr-only">
                Recent sessions
              </h2>
              {limited && !sessions.length ? (
                <p className="home-empty">No recent sessions shown. Older sessions are available in Search.</p>
              ) : allSessions.length === 0 || allPending ? (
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
                          projectLabel={projectNames?.size ? projectLabels.get(session.workspace_path) : undefined}
                          now={now}
                          loading={pendingSessionId === session.id}
                          pinned={pinnedIds.includes(session.id)}
                          unread={
                            unreadIds.includes(session.id) && !mutedIds.includes(session.id)
                          }
                          muted={mutedIds.includes(session.id)}
                          running={runningIdSet.has(session.id)}
                          onOpen={onOpenSession}
                          onBackground={onBackground}
                          onOpenMenu={onOpenSessionMenu}
                        />
                      ))}
                    </div>
                  </div>
                ))
              )}
              {browse && (
                <button className="button button-quiet" type="button" data-result-item="" aria-keyshortcuts={RESULT_KEYS}
                  disabled={browseDisabled}
                  onClick={(event) => { if (!resultFieldBlocked(event.currentTarget)) onSearch(''); }}>
                  View all sessions
                </button>
              )}
            </section>
          </div>
        )}
      </div>
    </div>
  );
}
