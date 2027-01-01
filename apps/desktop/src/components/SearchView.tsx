// Dedicated global Search sessions view (T5.1, T20, T24): a large autofocused
// input that searches top-level sessions across every project.
//
// * Empty query: every recent session (newest first, pinned first), as before.
// * One character: terse "Type at least 2 characters." hint, no backend call.
// * Two or more characters: debounced (180 ms) full-text search through the
//   host `search_sessions` command (titles + stored transcript text/tool
//   content across all visible projects), with stale-response suppression,
//   a loading state, and an inline error + Retry. Results are ranked by the
//   host (title matches first, then match count, then recency); pinned
//   sessions sort first (T20) and archived sessions are hidden unless
//   "Show archived (N)" is pressed, which includes them with an Archived badge
//   and an Unarchive action. T31 adds the same pattern for hidden sessions:
//   "Show hidden (N)" includes them with a Hidden badge and an Unhide action;
//   pending-delete rows are always omitted. Hits render match count +
//   plain-text snippets with safe highlighted segments.
import { loadProjectNames, namedProjects, type ProjectNames } from '../lib/projectNames';
import { useEffect, useId, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { Archive, Eye, Search, X } from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import type { HomeOverview, HomeSession, ProjectDto, SessionSearchHit, SessionSearchVisibility } from '../contract';
import { cancelSessionSearch, searchVisibleSessions } from '../contract';
import { describeError } from '../lib/format';
import { searchConsumerId } from '../lib/searchConsumer';
import { recentPage, useSearchRecents, type RecentPage } from '../lib/searchRecents';
import { resultFieldBlocked, useResultKeys } from '../lib/sessionResultKeys';
import { hasOlderSessions, HOME_SESSION_LIMIT, searchHomeSessions } from '../lib/home';
import type { HomeBoard } from '../lib/homeQuick';
import { normalizeSessionId, parseSessionMention } from '../lib/sessionMentions';
import { mentionSearchHits, parseSessionReference, referenceMatch, unresolvedReference } from '../lib/sessionReference';
import { SearchReference, type OpenReference } from './SearchReference';
import { searchProjects, type SearchProject } from '../lib/searchProjects';
import { SearchProjects } from './SearchProjects';
import { SearchMore } from './SearchMore';
import { RecentPages } from './RecentPages';
import type { SearchTrail } from '../lib/searchMore';
import {
  SEARCH_DEBOUNCE_MS,
  SEARCH_EXPANDED_LIMIT,
  SEARCH_QUERY_MAX_CHARS,
  SEARCH_RESULT_LIMIT,
  archivedSearchHitCount,
  checkedSearchPage,
  searchFilterKey,
  hiddenSearchHitCount,
  searchProjectOptions,
  searchQueryState,
  searchTarget,
  type SearchTarget,
  sessionCountLabel,
  visibleSearchHits,
} from '../lib/search';
import type { ContextMenuPoint } from '../lib/contextMenu';
import { SessionResultRow, type BackgroundOpen } from './SessionResultRow';
import { useSearchCriteria } from './SearchCriteria';
import { Spinner } from './ui';

type SearchOutcome = { query: string; workspace: string; filterKey: string | null } & (
  | { status: 'loading' }
  | ({ status: 'ready'; expanded?: boolean; changed?: boolean; trail?: SearchTrail } & ReturnType<typeof checkedSearchPage>)
  | { status: 'error'; message: string }
);

type SearchState = { status: 'idle' } | SearchOutcome;

const NO_HITS: SessionSearchHit[] = [];
const NO_SESSION_IDS: readonly string[] = [];
const NO_PROJECTS: ProjectDto[] = [];
const NO_EXTRA_PINS: readonly HomeSession[] = [];

// A duplicate ID must never be routed through the ID-only fallback,
// even if changing the project filter would hide the conflicting owner.
function uniqueSessions<T extends HomeSession>(rows: readonly T[], keep: (row: T) => boolean) {
  const counts = new Map<string, number>();
  for (const row of rows) {
    const id = normalizeSessionId(row.id) ?? row.id;
    counts.set(id, (counts.get(id) ?? 0) + 1);
  }
  return rows.filter((row) => row.parent_id === null && counts.get(row.id) === 1 && keep(row));
}

export function SearchView({
  sessions: recent,
  olderPins = NO_EXTRA_PINS,
  projects = NO_PROJECTS,
  projectNames,
  historyOverview,
  historyBoard,
  onPickReference,
  onOpenReference,
  hiddenEmptyIds = NO_SESSION_IDS,
  initialWorkspace = '',
  loading,
  error,
  initialQuery,
  focusSignal,
  pendingSessionId,
  searchShortcut,
  pinnedIds = NO_SESSION_IDS,
  archivedIds = NO_SESSION_IDS,
  unreadIds = [],
  mutedIds = [],
  runningSessionId = null,
  runningSessionIds = [],
  hiddenIds = NO_SESSION_IDS,
  pendingDeletedIds = NO_SESSION_IDS,
  canActivate,
  onOpenSession,
  onOpenMatch,
  onBackground,
  onUnarchive,
  onUnhide,
  onRetry,
  onOpenSessionMenu,
}: {
  sessions: readonly HomeSession[];
  /** Additional active-project pins, separate from each native history page. */
  olderPins?: readonly HomeSession[];
  projects?: readonly ProjectDto[];
  projectNames?: ProjectNames;
  /** Unfiltered Home snapshot for detecting when other projects filled the list. */
  historyOverview?: HomeOverview;
  historyBoard?: HomeBoard;
  onPickReference?: (row: HomeSession, source: HomeOverview, current: () => boolean) => void;
  onOpenReference?: OpenReference;
  hiddenEmptyIds?: readonly string[];
  initialWorkspace?: string;
  loading: boolean;
  error: string | null;
  initialQuery: string;
  /** Bumped by mod+shift+f / Home search submit to refocus + reset the query. */
  focusSignal: number;
  pendingSessionId: string | null;
  searchShortcut: string;
  /** Pinned session ids (T20): pinned threads sort first. */
  pinnedIds?: readonly string[];
  /** Archived session ids (T20): hidden unless "Show archived" is on. */
  archivedIds?: readonly string[];
  /** T31: unread marks; muted rows hide the unread dot. */
  unreadIds?: readonly string[];
  /** T31: muted ids (BellOff marker). */
  mutedIds?: readonly string[];
  /** T56: legacy single running session id (spinner marker). */
  runningSessionId?: string | null;
  /** T70: every running session id (multiple concurrent turns). */
  runningSessionIds?: readonly string[];
  /** T31: hidden session ids — hidden unless "Show hidden" is on. */
  hiddenIds?: readonly string[];
  /** T31: pending-delete ids — always omitted until the undo window settles. */
  pendingDeletedIds?: readonly string[];
  canActivate?: (row: HomeSession) => boolean;
  onOpenSession: (row: HomeSession, current: () => boolean, archived?: true) => void;
  onOpenMatch?: (target: SearchTarget, current: () => boolean) => void;
  onBackground?: BackgroundOpen;
  /** Restore an archived session from a "Show archived" result row. */
  onUnarchive: (sessionId: string) => void;
  /** Restore a hidden session from a "Show hidden" result row (T31). */
  onUnhide: (sessionId: string) => void;
  onRetry: () => void;
  /** T27: open the existing session actions menu at the right-click pointer. */
  onOpenSessionMenu?: (session: HomeSession, anchor: HTMLElement, point: ContextMenuPoint) => void;
}) {
  const runningIdSet = new Set(
    runningSessionIds.length > 0
      ? runningSessionIds
      : runningSessionId !== null
        ? [runningSessionId]
        : [],
  );
  const [query, setQuery] = useState(initialQuery);
  const [workspace, setWorkspace] = useState(initialWorkspace);
  const options = useMemo(() => searchProjectOptions(namedProjects(projects, projectNames)),
    [projects, projectNames]);
  // A stale or temporarily missing selection must never enlarge the search.
  const unavailable = workspace !== '' && !options.has(workspace);
  const [showArchived, setShowArchived] = useState(false);
  const [showHidden, setShowHidden] = useState(false);
  // Empty searches and legacy arrays filter locally, without a new search
  // sequence. Toggling back must not revive an earlier activation.
  const visibilityRevision = useRef(0);
  const [now] = useState(() => Date.now());
  const [search, setSearch] = useState<SearchState>({ status: 'idle' });
  const [retryNonce, setRetryNonce] = useState(0);
  const [historyRetry, setHistoryRetry] = useState(0);
  const inputRef = useRef<HTMLInputElement>(null);
  const resultsRef = useRef<HTMLDivElement>(null);
  const expandedFocus = useRef<{ page: SearchState; seen: Set<string> } | null>(null);
  const scopeRef = useRef<HTMLSelectElement>(null);
  const statusId = useId();
  const resultKeys = useResultKeys(query.length ? clearSearch : undefined);
  const appliedSignal = useRef<number | null>(null);
  // Monotonic request id: only the response for the latest request may land.
  const searchSeq = useRef(0);
  const [consumer] = useState(searchConsumerId);
  const trimmed = query.trim();
  const queryState = searchQueryState(query);
  const filtering = queryState !== 'empty';
  const { criteria, error: criteriaError, current: currentCriteria, reset: resetCriteria,
    trigger: criteriaTrigger, panel: criteriaPanel } = useSearchCriteria(queryState === 'ready', inputRef);
  const searching = !unavailable && queryState === 'ready' && !criteriaError;

  function clearSearch() {
    setQuery('');
    resetCriteria();
    inputRef.current?.focus();
  }

  // Focus the input and apply the incoming query on entry and on every
  // mod+shift+f / Home-search signal bump (select-all so typing starts fresh).
  useEffect(() => {
    if (appliedSignal.current === focusSignal) return;
    appliedSignal.current = focusSignal;
    setQuery(initialQuery);
    setWorkspace(initialWorkspace);
    resetCriteria();
    queueMicrotask(() => {
      const input = inputRef.current;
      if (!input) return;
      input.focus();
      input.select();
    });
  }, [focusSignal, initialQuery, initialWorkspace, resetCriteria]);

  const history = useSearchRecents(historyOverview, unavailable ? '' : workspace, loading, historyRetry, filtering);
  const pageSource = workspace ? (history?.status === 'ready' ? history.source : undefined) : historyOverview;
  // Returning to the same project, clearing a query or receiving a fresh
  // Home snapshot starts a new visit. Never apply a prior visit's page.
  const firstRecent = useMemo(() => {
    if (!pageSource || pageSource.page?.offset !== 0 || !historyOverview || loading || error ||
        filtering || unavailable || historyBoard?.workspacePath !== historyOverview.workspace_path) return null;
    return recentPage(pageSource, historyOverview.workspace_path, workspace, pageSource === historyOverview);
  }, [pageSource, historyOverview, historyBoard?.workspacePath, workspace, loading, error, filtering, unavailable, focusSignal]);
  const [browsed, setBrowsed] = useState<{ first: RecentPage; page: RecentPage } | null>(null);
  const activeRecent = firstRecent && browsed?.first === firstRecent ? browsed.page : firstRecent;
  const displayedRecent = useRef<RecentPage | null>(null);
  const focusRecent = useRef<RecentPage | null>(null);
  useLayoutEffect(() => {
    displayedRecent.current = activeRecent;
    if (browsed && browsed.first !== firstRecent) setBrowsed(null);
    const focus = focusRecent.current;
    focusRecent.current = null;
    const input = inputRef.current;
    if (focus && focus === activeRecent && input && document.activeElement === document.body && !resultFieldBlocked(input)) {
      const row = resultsRef.current?.querySelector<HTMLButtonElement>('[data-result-item]');
      const target = row && !resultFieldBlocked(row) ? row : input;
      target.focus({ preventScroll: true });
      target.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
    }
    return () => { displayedRecent.current = null; };
  }, [firstRecent, activeRecent, browsed]);
  const sessions = useMemo(() => {
    if (history && history.status !== 'ready') return [];
    const page = activeRecent?.sessions ?? history?.sessions ?? recent;
    // The project-specific page can contain a pin absent from the global
    // overview. Its original rows and duplicate checks always win.
    const rows = uniqueSessions(page, row => !workspace || row.workspace_path === workspace);
    if (activeRecent?.offset || !olderPins.length || (history && !history.truncated) || loading || error || !historyBoard || !historyOverview ||
        historyBoard.workspacePath !== historyOverview.workspace_path ||
        (workspace && workspace !== historyBoard.workspacePath)) return rows;
    const present = new Set(page.map(row => normalizeSessionId(row.id) ?? row.id));
    return rows.concat(olderPins.filter(row => !present.has(row.id) && row.workspace_path === historyBoard.workspacePath));
  }, [activeRecent, history, recent, workspace, olderPins, loading, error, historyBoard?.workspacePath, historyOverview]);

  const filters = useMemo(() => searching ? searchFilterKey({
    archivedIds, hiddenIds, pinnedIds, showArchived, showHidden,
  }, pendingDeletedIds, hiddenEmptyIds, criteria) : null, [
    searching, archivedIds, hiddenIds, pinnedIds, showArchived, showHidden, pendingDeletedIds, hiddenEmptyIds, criteria,
  ]);
  // A legacy array is independent of visibility. Its local overlays still
  // update immediately. A filtered page is valid for one exact policy only.
  const filterKey = !criteria && filters !== null && search.status === 'ready' && search.counts === null &&
    search.query === trimmed && search.workspace === workspace ? search.filterKey : filters;

  // Debounced full-text search with stale-response suppression. A new query
  // (or Retry) invalidates every in-flight request; responses for anything but
  // the newest request id are dropped, so stale results can never render.
  useEffect(() => {
    if (!searching) {
      searchSeq.current += 1;
      setSearch({ status: 'idle' });
      return;
    }
    const seq = (searchSeq.current += 1);
    const pendingQuery = trimmed;
    const request = { consumer, sequence: seq };
    let inFlight = false;
    if (filterKey === null) {
      setSearch({ status: 'error', query: pendingQuery, workspace, filterKey,
        message: 'Check the session filters and try again.' });
      return;
    }
    setSearch({ status: 'loading', query: pendingQuery, workspace, filterKey });
    const timer = window.setTimeout(() => {
      void (async () => {
        try {
          inFlight = true;
          const visibility = JSON.parse(filterKey) as SessionSearchVisibility;
          const reply = await searchVisibleSessions(
            pendingQuery, SEARCH_RESULT_LIMIT, workspace || undefined, request, visibility,
          );
          if (searchSeq.current !== seq) return;
          const page = checkedSearchPage(reply, visibility);
          if (workspace && page.hits.some((hit) => hit.workspace_path !== workspace)) {
            throw new Error('The project results changed. Try again.');
          }
          setSearch({ status: 'ready', query: pendingQuery, workspace, filterKey, ...page });
        } catch (reason) {
          if (searchSeq.current !== seq) return;
          setSearch({
            status: 'error',
            query: pendingQuery,
            workspace,
            filterKey,
            message: describeError(reason),
          });
        } finally {
          inFlight = false;
        }
      })();
    }, SEARCH_DEBOUNCE_MS);
    return () => {
      window.clearTimeout(timer);
      if (inFlight) void cancelSessionSearch(request).catch(() => {});
    };
  }, [searching, trimmed, workspace, retryNonce, consumer, filterKey]);

  // Drop any response that resolves after the view unmounts.
  useEffect(
    () => () => {
      searchSeq.current += 1;
    },
    [],
  );

  const outcome: SearchOutcome | null =
    searching && search.status !== 'idle' && search.query === trimmed && search.workspace === workspace &&
    search.filterKey === filterKey ? search : null;
  const searchLoading = searching && (!outcome || outcome.status === 'loading');
  const searchError = outcome?.status === 'error' ? outcome : null;
  const searchReady = outcome?.status === 'ready' ? outcome : null;
  const resultArchived = searchReady?.counts?.archivedRows ?? NO_SESSION_IDS;
  const archivedSet = useMemo(() => new Set([...archivedIds, ...resultArchived]), [archivedIds, resultArchived]);
  const hiddenSet = useMemo(() => new Set(hiddenIds), [hiddenIds]);
  const pendingSet = useMemo(
    () => new Set([...pendingDeletedIds, ...hiddenEmptyIds]), [pendingDeletedIds, hiddenEmptyIds],
  );
  const overviewArchivedCount = useMemo(
    () => sessions.filter((session) => !pendingSet.has(session.id) && archivedSet.has(session.id)).length,
    [sessions, archivedSet, pendingSet],
  );
  const overviewHiddenCount = useMemo(
    () => sessions.filter((session) => !pendingSet.has(session.id) && hiddenSet.has(session.id)).length,
    [sessions, hiddenSet, pendingSet],
  );
  // Pending-delete rows never count or render, even under "Show hidden".
  const rawHits = useMemo(() => {
    return uniqueSessions(searchReady?.hits ?? NO_HITS, (row) => !pendingSet.has(row.id));
  }, [searchReady, pendingSet]);
  const hitsArchivedCount = useMemo(
    () => searchReady?.counts?.archived ?? archivedSearchHitCount(rawHits, archivedIds),
    [rawHits, archivedIds, searchReady],
  );
  const hitsHiddenCount = useMemo(
    () => searchReady?.counts?.hidden ?? hiddenSearchHitCount(rawHits, hiddenIds),
    [rawHits, hiddenIds, searchReady],
  );
  // During loading/empty/min-length the toggles show the overlay sessions in
  // the Home overview; once a search settles they show matching hits.
  const archivedCount = searchReady !== null ? hitsArchivedCount : overviewArchivedCount;
  const hiddenCount = searchReady !== null ? hitsHiddenCount : overviewHiddenCount;

  const candidates = useMemo(() => filtering ? [] : sessions.filter((session) =>
    (showArchived || !archivedSet.has(session.id)) && (showHidden || !hiddenSet.has(session.id)) &&
    !pendingSet.has(session.id)), [filtering, sessions, archivedSet, hiddenSet, showArchived, showHidden, pendingSet]);
  const recents = useMemo(
    () => searchHomeSessions(candidates, '', pinnedIds),
    [candidates, pinnedIds],
  );
  const olderCount = useMemo(() => {
    if (!olderPins.length) return 0;
    const extra = new Set(olderPins);
    return recents.filter(row => extra.has(row)).length;
  }, [olderPins, recents]);
  const mention = searching ? parseSessionMention(trimmed) : null;
  const textHits = useMemo(
    () =>
      mentionSearchHits(visibleSearchHits(rawHits, {
        archivedIds,
        hiddenIds,
        pinnedIds,
        showArchived,
        showHidden,
      }), mention),
    [rawHits, archivedIds, hiddenIds, pinnedIds, showArchived, showHidden, mention],
  );
  // An exact copied ID is available immediately from visible metadata.
  // Keep full-text matches (including snippets for that chat), with no
  // second request and no reliance on the success of the first one.
  // A metadata shortcut cannot prove a match falls inside the requested
  // days and would preempt the native order.
  const id = searching && !criteria ? parseSessionReference(trimmed) : null;
  const direct = useMemo(() => {
    if (!id || !historyBoard || !historyOverview || !onPickReference || pendingSet.has(id)) return null;
    const scoped = history?.status === 'ready' && history.sessions.find((row) => row.id === id);
    // An older project may have been outside the global 200-row cutoff.
    // Its owner-checked recents are valid only for the selected project.
    const source = scoped && scoped.workspace_path === workspace && !historyOverview.sessions.some((r) => r.id === id)
      ? { ...historyOverview, sessions: [...historyOverview.sessions, scoped] } : historyOverview;
    return referenceMatch(sessions, id, {
      board: historyBoard, source, loading, error: !!error,
      archived: archivedIds, hidden: hiddenIds, pending: pendingDeletedIds,
    });
  }, [id, sessions, history, workspace, historyOverview, historyBoard, onPickReference, loading, error,
    archivedIds, hiddenIds, pendingDeletedIds, pendingSet]);
  const sameId = direct ? searchReady?.hits.filter((hit) => normalizeSessionId(hit.id) === direct.id) : undefined;
  const hit = sameId?.[0];
  const reference = !hit ? direct : sameId?.length === 1 && hit.id === direct?.id && hit.parent_id === null &&
    hit.workspace_path === direct?.workspace_path && hit.created_at === direct.created_at ? hit : null;
  const visibleHits: (HomeSession | SessionSearchHit)[] = direct
    ? [...(reference ? [reference] : []), ...textHits.filter((row) => row.id !== direct.id)] : textHits;
  const firstPage = !!searchReady && !searchReady.expanded && !searchReady.trail &&
    searchReady.next?.kind !== 'older' && searchReady.hits.length === SEARCH_RESULT_LIMIT;
  const more = searchReady && searchReady.counts && pendingSessionId === null &&
    (firstPage || !!searchReady.next || (searchReady.trail?.number ?? 1) > 1);
  useLayoutEffect(() => {
    const pending = expandedFocus.current;
    if (!pending) return;
    expandedFocus.current = null;
    const input = inputRef.current;
    if (!input || document.activeElement !== document.body || resultFieldBlocked(input) ||
        !searchReady || searchReady !== pending.page) return;
    const index = searchReady.changed ? -1 : visibleHits.findIndex(row => !pending.seen.has(row.id));
    const row = resultsRef.current?.querySelectorAll<HTMLButtonElement>('[data-result-item]')[index];
    const target = row && !resultFieldBlocked(row) ? row : input;
    target.focus({ preventScroll: true });
    target.scrollIntoView?.({ block: 'nearest', inline: 'nearest' });
  }, [searchReady, visibleHits]);
  // Only offer a lookup after a settled search. Do not present an ID
  // action for a conflicting row, a filtered result or a hidden owner.
  const lookup = id && onOpenReference && !direct && historyBoard && historyOverview && !loading && !error &&
    !showArchived && !showHidden && !hiddenSet.has(id) && !archivedSet.has(id) && !pendingSet.has(id) &&
    pendingSessionId === null && searchReady &&
    ![recent, sessions, searchReady.hits].some((rows) => rows.some((row) => normalizeSessionId(row.id) === id)) &&
    unresolvedReference(id, workspace, historyBoard, historyOverview);
  const projectMatches = useMemo(() =>
    !workspace && !id && !loading && !error && !criteria && !showArchived && !showHidden &&
      pendingSessionId === null && searchReady
      ? searchProjects(trimmed, projects, historyOverview, historyBoard, projectNames)
        .filter((row) => options.get(row.path) === row.name)
      : [], [workspace, id, loading, error, criteria, showArchived, showHidden, pendingSessionId, searchReady,
        trimmed, projects, historyOverview, historyBoard, projectNames, options]);
  // Read the actual controls too. Pointer and key events can arrive
  // between a native edit and React replacing its previous result rows.
  function currentSearch() {
    return !!inputRef.current?.isConnected && inputRef.current.value === query &&
      (scopeRef.current?.value ?? '') === workspace && !unavailable && currentCriteria();
  }
  function currentRow(row: HomeSession) {
    return currentSearch() && displayedRecent.current === activeRecent &&
      (!workspace || row.workspace_path === workspace) && (canActivate?.(row) ?? true);
  }
  function browseProject(project: SearchProject) {
    const scope = scopeRef.current;
    // A rename from another window can precede the storage event. Verify
    // the visible shortcut still has one owner and one selectable option.
    if (!currentSearch() || !scope?.isConnected || !projectMatches.includes(project) ||
        Array.from(scope.options).filter(option =>
          !option.disabled && option.value === project.path && option.textContent === project.name).length !== 1) return;
    const latest = searchProjects(trimmed, projects, historyOverview, historyBoard,
      projectNames ? loadProjectNames() : undefined);
    if (!latest.some(row => row.path === project.path && row.name === project.name)) {
      inputRef.current?.focus();
      return;
    }
    setWorkspace(project.path);
    clearSearch();
  }
  function choose(row: HomeSession | SessionSearchHit, snippet = 0) {
    const sequence = searchSeq.current;
    const visibility = visibilityRevision.current;
    const current = () => searchSeq.current === sequence && visibilityRevision.current === visibility && currentRow(row);
    if (row === reference && historyOverview && onPickReference) {
      onPickReference(row, historyOverview, current);
      return;
    }
    if (archivedSet.has(row.id)) {
      if (showArchived) onOpenSession(row, current, true);
      return;
    }
    const target = onOpenMatch && 'match_count' in row && !hiddenSet.has(row.id) &&
      searchTarget(row, trimmed, snippet);
    if (!target || !onOpenMatch) {
      onOpenSession(row, current);
      return;
    }
    onOpenMatch(target, current);
  }

  const hasResults = !!lookup || !!more || (!!activeRecent && pendingSessionId === null) || projectMatches.length > 0 ||
    (!unavailable && (filtering ? visibleHits : recents).some((row) => row.id !== pendingSessionId));
  const initialLoading = loading && sessions.length === 0 && queryState === 'empty';
  const allSessionsPending =
    sessions.length > 0 && sessions.every((session) => pendingSet.has(session.id));
  const allArchivedHidden =
    !showArchived && overviewArchivedCount > 0 && candidates.length === 0;
  const allSessionsArchived =
    !showArchived &&
    overviewArchivedCount > 0 &&
    sessions.every((session) => archivedSet.has(session.id));
  const allSessionsHidden =
    !showHidden &&
    overviewHiddenCount > 0 &&
    sessions.every((session) => hiddenSet.has(session.id));
  const allSearchMatchesArchived =
    !showArchived &&
    hitsArchivedCount > 0 &&
    visibleHits.length === 0 &&
    (searchReady?.counts ? showHidden || hitsHiddenCount === 0 : rawHits.every((hit) => archivedSet.has(hit.id)));
  const allSearchMatchesHidden =
    !showHidden &&
    hitsHiddenCount > 0 &&
    visibleHits.length === 0 &&
    (searchReady?.counts ? showArchived || hitsArchivedCount === 0 : rawHits.every((hit) => hiddenSet.has(hit.id)));
  const allSearchMatchesFiltered =
    visibleHits.length === 0 &&
    ((!showArchived && hitsArchivedCount > 0) || (!showHidden && hitsHiddenCount > 0)) &&
    !allSearchMatchesArchived &&
    !allSearchMatchesHidden;
  const onlyProjects = projectMatches.length > 0 && !visibleHits.length &&
    !allSearchMatchesArchived && !allSearchMatchesHidden && !allSearchMatchesFiltered;

  const limited = workspace ? history?.status === 'ready' && history.truncated :
    hasOlderSessions(historyOverview?.projects ?? projects);
  let summary = '';
  if (queryState === 'empty') {
    summary = `${sessionCountLabel(recents.length)}${
      showArchived && overviewArchivedCount > 0 ? ' · incl. archived' : ''
    }${showHidden && overviewHiddenCount > 0 ? ' · incl. hidden' : ''}`;
    if (olderCount) summary += ' · including ' + olderCount + (olderCount === 1 ? ' older pin' : ' older pins');
    if (activeRecent) {
      summary += ' · page ' + (activeRecent.offset / HOME_SESSION_LIMIT + 1) + ' of ' +
        Math.ceil(activeRecent.total / HOME_SESSION_LIMIT);
    } else if (limited) {
      summary += olderCount ? ' · recent list limited to 200' : ' · most recent 200';
    }
  } else if (reference) {
    summary = `${sessionCountLabel(visibleHits.length)} · exact ID first${searchLoading ? ' · searching…' : ''}`;
  } else if (onlyProjects || (lookup && !visibleHits.length)) {
    summary = 'No text matches';
  } else if (searchReady !== null) {
    summary =
      visibleHits.length === 0 ? 'No matches' : sessionCountLabel(visibleHits.length);
  } else if (searchLoading) {
    summary = 'Searching…';
  }
  if (firstPage) summary += ' · ' + SEARCH_RESULT_LIMIT + '-result limit';
  else if (searchReady?.expanded) {
    if (searchReady.changed) summary += ' · results updated';
    summary += searchReady.hits.length === SEARCH_EXPANDED_LIMIT
      ? ' · ' + SEARCH_EXPANDED_LIMIT + '-result limit' : ' · checked up to ' + SEARCH_EXPANDED_LIMIT;
  }

  if (searchReady?.trail) summary += ' · page ' + searchReady.trail.number;
  if (searchReady?.next?.kind === 'older') summary += ' · older chats available';
  if (searchReady?.partial) summary += ' · a long chat may have more matches';

  // Keep one live node mounted across requests. The field can describe a
  // settled empty state without echoing a private query, title or snippet.
  const noRecents = limited ? 'No recent sessions shown. Search older sessions by title or message.' :
    workspace ? 'No recent sessions here. Search this project by title or message.' : 'No sessions yet.';
  const unavailableMessage = loading ? 'Checking project…' : 'This project is no longer available. Choose another project.';
  const minimum = 'Type at least 2 characters.';
  let announcement = summary;
  if (unavailable) announcement = unavailableMessage;
  else if (criteriaError && queryState === 'ready') announcement = '';
  else if (history?.status === 'error' || (searchError && !reference)) announcement = '';
  else if (queryState === 'too-short') announcement = minimum;
  else if (!filtering && (initialLoading || history?.status === 'pending')) announcement = 'Loading…';
  else if (activeRecent && !recents.length) announcement = summary + '. Check filters or browse another page.';
  else if (!filtering && (!sessions.length || allSessionsPending)) announcement = noRecents;
  else if (!filtering && limited && !recents.length) announcement = summary + '. Check filters or search older sessions.';
  else if (lookup) announcement = summary + '. Open chat by ID available.';
  else if (onlyProjects) announcement = summary;
  else if (filtering ? searchReady && !visibleHits.length : !recents.length) {
    if (filtering ? allSearchMatchesHidden : allSessionsHidden) {
      announcement = 'All hidden. Turn on Show hidden to restore a session.';
    } else if (filtering ? allSearchMatchesArchived : allSessionsArchived) {
      announcement = 'All archived. Turn on Show archived to restore a session.';
    } else if (!filtering || allSearchMatchesFiltered) {
      announcement = 'Turn on Show archived and Show hidden to see these sessions.';
    } else announcement = searchReady?.next || searchReady?.partial || searchReady?.trail
      ? summary : 'No matches. Try another word or clear search.';
  }

  if (projectMatches.length) announcement += ' Browse recent chats in matching projects.';

  const filterToggles = (
    <span className="search-filter-toggles">
      <button
        type="button"
        className="search-archived-toggle"
        aria-pressed={showArchived}
        title="Include archived sessions"
        onClick={() => { visibilityRevision.current += 1; setShowArchived((current) => !current); }}
      >
        <Archive size={12} aria-hidden="true" />
        <span>Show archived</span>
        <span className="search-archived-count">({archivedCount})</span>
      </button>
      <button
        type="button"
        className="search-archived-toggle search-hidden-toggle"
        aria-pressed={showHidden}
        title="Include hidden sessions"
        onClick={() => { visibilityRevision.current += 1; setShowHidden((current) => !current); }}
      >
        <Eye size={12} aria-hidden="true" />
        <span>Show hidden</span>
        <span className="search-archived-count">({hiddenCount})</span>
      </button>
    </span>
  );

  return (
    <div className="content-viewport search-viewport">
      <div className="view-content search-content" {...resultKeys}>
        <header className="search-head">
          <h1 className="search-title">Search sessions</h1>
          {(options.size > 0 || unavailable) && (
            <select
              ref={scopeRef}
              className="settings-select search-project-select"
              aria-label="Search in project"
              title={unavailable ? 'Project unavailable' : workspace || 'All projects'}
              value={workspace}
              onChange={(event) => setWorkspace(event.currentTarget.value)}
            >
              <option value="">All projects</option>
              {unavailable && <option value={workspace} disabled>Project unavailable</option>}
              {Array.from(options, ([path, label]) => (
                <option key={path} value={path} title={path}>{label}</option>
              ))}
            </select>
          )}
        </header>

        <div className={`search-field${filtering ? ' is-filtering' : ''}`} onMouseDown={focusFilterField}>
          <Search size={17} className="search-field-icon" aria-hidden="true" />
          <input
            ref={inputRef}
            type="search"
            className="search-field-input"
            data-result-input=""
            aria-keyshortcuts={hasResults ? 'ArrowDown' : undefined}
            aria-description={hasResults ? 'Press Down Arrow to focus results.' : undefined}
            aria-describedby={!hasResults && announcement ? statusId : undefined}
            placeholder="Search sessions…"
            aria-label="Search sessions"
            value={query}
            maxLength={SEARCH_QUERY_MAX_CHARS}
            onChange={(event) => setQuery(event.target.value)}
            autoComplete="off"
            spellCheck={false}
            enterKeyHint="search"
          />
          {filtering ? (
            <button
              type="button"
              className="search-field-clear"
              aria-label="Clear search"
              title="Clear search"
              onClick={clearSearch}
            >
              <X size={14} aria-hidden="true" />
            </button>
          ) : searchShortcut.length > 0 ? (
            <kbd className="search-field-kbd" aria-hidden="true">
              {searchShortcut}
            </kbd>
          ) : null}
          {criteriaTrigger}
        </div>
        {criteriaPanel}

        <span id={statusId} className="sr-only" role="status" aria-atomic="true">{announcement}</span>
        {error !== null && queryState !== 'ready' && (
          <div className="search-error error-banner" role="alert">
            <span>Could not load sessions: {error}</span>
            <button type="button" className="button button-quiet home-retry" onClick={onRetry}>
              Retry
            </button>
          </div>
        )}

        {unavailable ? (
          <div className="search-error error-banner">
            {unavailableMessage}
          </div>
        ) : history?.status === 'error' ? (
          <div className="search-error error-banner" role="alert">
            <span>Could not load recent sessions for this project.</span>
            <button type="button" className="button button-quiet home-retry"
              onClick={() => setHistoryRetry((current) => current + 1)}>
              Retry
            </button>
          </div>
        ) : queryState === 'empty' ? (
          initialLoading || history?.status === 'pending' ? (
            <div className="search-loading">
              <Spinner size={15} />
              <span>Loading…</span>
            </div>
          ) : !activeRecent && (sessions.length === 0 || allSessionsPending) ? (
            <p className="search-empty">
              {noRecents}
            </p>
          ) : (
            <>
              <div className="search-tools">
                <div className="search-summary">
                  {summary}
                </div>
                {filterToggles}
              </div>
              {recents.length === 0 ? (
                limited ? (
                  <div className="search-no-results">
                    <p className="search-no-results-title">{activeRecent ? 'No sessions shown on this page' : 'No recent sessions shown'}</p>
                    <p className="search-no-results-hint">{activeRecent
                      ? 'Check filters or browse another page.'
                      : 'Check filters or search older sessions by title or message.'}</p>
                  </div>
                ) : allSessionsHidden ? (
                  <div className="search-no-results">
                    <p className="search-no-results-title">All sessions hidden</p>
                    <p className="search-no-results-hint">Turn on “Show hidden” to restore one.</p>
                  </div>
                ) : allSessionsArchived ? (
                  <div className="search-no-results">
                    <p className="search-no-results-title">All sessions archived</p>
                    <p className="search-no-results-hint">Turn on “Show archived” to restore one.</p>
                  </div>
                ) : allArchivedHidden ? (
                  <div className="search-no-results">
                    <p className="search-no-results-title">No sessions shown</p>
                    <p className="search-no-results-hint">
                      Turn on “Show archived” and “Show hidden” to see them.
                    </p>
                  </div>
                ) : (
                  <div className="search-no-results">
                    <p className="search-no-results-title">All sessions hidden or archived</p>
                    <p className="search-no-results-hint">
                      Turn on “Show archived” and “Show hidden” to see them.
                    </p>
                  </div>
                )
              ) : (
                <div key={workspace} ref={resultsRef} className="search-results" role="list" aria-label="Recent sessions">
                  {recents.map((session) => (
                    <div role="listitem" key={session.id}>
                      <SessionResultRow
                        session={session}
                        projectLabel={projectNames?.size ? options.get(session.workspace_path) : undefined}
                        now={now}
                        loading={pendingSessionId === session.id}
                        archived={archivedSet.has(session.id)}
                        pinned={pinnedIds.includes(session.id)}
                        unread={
                          unreadIds.includes(session.id) && !mutedIds.includes(session.id)
                        }
                        muted={mutedIds.includes(session.id)}
                        running={runningIdSet.has(session.id)}
                        hidden={hiddenSet.has(session.id)}
                        canActivate={() => pendingSessionId === null && currentRow(session)}
                        onOpen={() => choose(session)}
                        onBackground={onBackground}
                        onUnarchive={onUnarchive}
                        onUnhide={onUnhide}
                        onOpenMenu={onOpenSessionMenu}
                      />
                    </div>
                  ))}
                </div>
              )}
              {firstRecent && activeRecent && pendingSessionId === null && (
                <RecentPages key={JSON.stringify([workspace, focusSignal, activeRecent.offset, activeRecent.stamp,
                  showArchived, showHidden])} page={activeRecent}
                  current={() => currentSearch() && displayedRecent.current === activeRecent}
                  accept={(page) => {
                    focusRecent.current = page;
                    setBrowsed({ first: firstRecent, page });
                  }}
                  refresh={() => {
                    inputRef.current?.focus();
                    onRetry();
                  }} />
              )}
            </>
          )
        ) : queryState === 'too-short' ? (
          <>
            <div className="search-tools">
              <div className="search-summary" />
              {filterToggles}
            </div>
            <p className="search-hint">{minimum}</p>
          </>
        ) : criteriaError ? null : (
          <>
            {searchError && (
              <div className="search-error error-banner" role="alert">
                <span>Could not search sessions: {searchError.message}</span>
                <button
                  type="button"
                  className="button button-quiet home-retry"
                  onClick={() => setRetryNonce((current) => current + 1)}
                >
                  Retry
                </button>
              </div>
            )}
            <div className="search-tools">
              <div className="search-summary">
                {summary}
              </div>
              {filterToggles}
            </div>
            {lookup && (
              <SearchReference key={JSON.stringify([focusSignal, workspace, query])} onOpen={(active) => {
                const seq = searchSeq.current;
                return onOpenReference(id, workspace, () => active() && searchSeq.current === seq && currentSearch());
              }} />
            )}
            {onlyProjects || (lookup && !visibleHits.length) || (searchError && !reference) ? null : !reference && searchReady === null ? (
              <div className="search-loading">
                <Spinner size={15} />
                <span>Searching…</span>
              </div>
            ) : visibleHits.length === 0 ? (
              allSearchMatchesHidden ? (
                <div className="search-no-results">
                  <p className="search-no-results-title">All matches hidden</p>
                  <p className="search-no-results-hint">Turn on “Show hidden” to restore one.</p>
                </div>
              ) : allSearchMatchesArchived ? (
                <div className="search-no-results">
                  <p className="search-no-results-title">All matches archived</p>
                  <p className="search-no-results-hint">Turn on “Show archived” to restore one.</p>
                </div>
              ) : allSearchMatchesFiltered ? (
                <div className="search-no-results">
                  <p className="search-no-results-title">All matches hidden or archived</p>
                  <p className="search-no-results-hint">
                    Turn on “Show archived” and “Show hidden” to see them.
                  </p>
                </div>
              ) : (
                <div className="search-no-results">
                  <p className="search-no-results-title">{searchReady?.next || searchReady?.partial || searchReady?.trail
                    ? 'No matches on this page' : <>No sessions match “{trimmed}”</>}</p>
                  <p className="search-no-results-hint">{searchReady?.next?.kind === 'older'
                    ? 'Search older chats to keep looking.' : 'Try another word or clear search.'}</p>
                  <button
                    type="button"
                    className="button"
                    onClick={clearSearch}
                  >
                    Clear search
                  </button>
                </div>
              )
            ) : (
              <div key={workspace} ref={resultsRef} className="search-results" role="list" aria-label="Search results">
                {visibleHits.map((hit) => (
                  <div role="listitem" key={JSON.stringify([hit.id, hit.workspace_path, hit.created_at])}>
                    <SessionResultRow
                      session={hit}
                      projectLabel={projectNames?.size ? options.get(hit.workspace_path) : undefined}
                      now={now}
                      loading={pendingSessionId === hit.id}
                      archived={archivedSet.has(hit.id)}
                      pinned={pinnedIds.includes(hit.id)}
                      unread={unreadIds.includes(hit.id) && !mutedIds.includes(hit.id)}
                      muted={mutedIds.includes(hit.id)}
                      running={runningIdSet.has(hit.id)}
                      hidden={hiddenSet.has(hit.id)}
                      search={'match_count' in hit ? hit : undefined}
                      matchKind={hit === reference ? 'Exact ID' : mention ? 'Text match' : undefined}
                      canActivate={() => pendingSessionId === null && currentRow(hit)}
                      onOpen={() => choose(hit)}
                      onPickSnippet={onOpenMatch ? (index) => choose(hit, index) : undefined}
                      onBackground={onBackground}
                      onUnarchive={onUnarchive}
                      onUnhide={onUnhide}
                      onOpenMenu={onOpenSessionMenu}
                    />
                  </div>
                ))}
              </div>
            )}
            {more && (
              <SearchMore key={JSON.stringify([focusSignal, historyBoard?.workspacePath, workspace, query,
                searchReady.trail?.number, searchReady.expanded])}
                page={searchReady} expand={firstPage}
                restart={() => {
                  // Retire old buttons in this input event. A key arriving
                  // before the debounced request must not supersede its ID.
                  searchSeq.current += 1;
                  setSearch({ status: 'idle' });
                  setRetryNonce(current => current + 1);
                  inputRef.current?.focus();
                }}
                current={(request) => currentSearch() && (!request || request.sequence === searchSeq.current)}
                begin={() => ({ consumer, sequence: ++searchSeq.current })}
                accept={(next) => {
                  // Drop the old continuation and limit flags. Each response
                  // replaces the preceding batch, even when it has no hits.
                  const { query, workspace, filterKey } = searchReady;
                  const page = { status: 'ready' as const, query, workspace, filterKey, ...next };
                  expandedFocus.current = { page, seen: new Set(visibleHits.map(row => row.id)) };
                  setSearch(page);
                }} />
            )}
            {projectMatches.length > 0 && (
              <SearchProjects key={JSON.stringify([focusSignal, historyBoard?.workspacePath, query])}
                projects={projectMatches} onBrowse={browseProject} />
            )}
          </>
        )}
      </div>
    </div>
  );
}
