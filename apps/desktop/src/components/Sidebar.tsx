// OpenCode-style sidebar (T8) with a deliberate T11 exception: the real
// TruongCode app icon + name sits at the very top-left on every view and is a
// Home button (disabled while setup/loading/reconfigure or update-locked,
// matching the Home row). Top nav is Home (⌘B), Search sessions (no hint) and
// New session (⌘T); below a quiet project scope switcher and the session list
// with hover-revealed ⋯ actions. Settings stays pinned at the bottom-left on
// every view (plus ⌘, and the command palette). Row metadata lives in the row
// tooltip; macOS gets an overlay-titlebar drag spacer above the brand row (so
// the logo never collides with the traffic lights); the brand row's empty area
// is also a drag region.
//
// T62 hybrid project navigation: the scope switcher keeps the project menu but
// adds `All projects` at the top. In All-projects scope the list is grouped
// under collapsible project headers (folder + name + visible count, the active
// workspace marked `Current`), merging the active workspace's full board list
// (subagent children nested) with the bounded cross-workspace Home overview.
// Choosing one project in the menu switches/opens that workspace and scopes the
// list to it; clicking a session in another project opens it directly through
// the App's cross-project open path.
//
// T71 sidebar UX: the right edge is a real resizable separator (pointer drag
// with capture, ←/→/Home/End, double-click reset, persisted width applied before
// first paint via `--sidebar-width`). Project groups and Inbox groups are a
// remembered DSH-like tree: any group (including the active one) can collapse,
// state survives reloads, defaults collapse non-current groups only on a
// many-project rail, and navigating to a session auto-reveals its group. An
// in-progress ephemeral new-thread draft shows a single "New thread" draft row
// (text/staged content/non-default choices) that reopens the draft; an untouched
// New session leaves no row. Staged images/quotes stay in memory (T34/T46).
import { ProjectIcon } from './ProjectIcon';
import { ApplicationMenuButton } from './ApplicationMenu';
import type { ProjectNames } from '../lib/projectNames';
import {
  Fragment,
  memo,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
  type ComponentProps,
  type KeyboardEvent as ReactKeyboardEvent,
  type PointerEvent as ReactPointerEvent,
} from 'react';
import {
  ChevronDown,
  ChevronRight,
  ChevronsUpDown,
  FileText,
  Folders,
  Home,
  Loader2,
  Plus,
  Search,
  Settings as SettingsIcon,
  X,
} from 'lucide-react';
import type { HomeOverview, ProjectDto, SessionDto } from '../contract';
import { BRAND_NAME, brandHomeLabel } from '../lib/brand';
import {
  GroupSelected, indexSectionControls, sectionRecent, type SectionRowProps, type TabSectionControls,
} from './TabSections';
import { PinFolderHeader, type PinControls } from './PinFolders';
import { pinActivity } from '../lib/pinActivity';
import { pinLayout, type PinGesture } from '../lib/pinOrder';
import { usePinDrag } from './PinDrag';
import { closedSearchTrigger, type ShowClosedSearch } from '../lib/closedTabs';
import { middleClose, type DismissRow } from '../lib/sessionTabs';
import { layoutSessions, sessionTitle } from '../lib/sessions';
import {
  buildSidebarModel,
  overviewMayBeTruncated,
  sidebarScopeLabel,
  type SidebarScope,
  type SidebarSessionRow,
} from '../lib/sidebarProjects';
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
import { PROJECT_MENU_ID } from './ProjectMenu';
import { useTabHints } from './TabHints';
import { SidebarSession, type SidebarSessionActions } from './SidebarSession';
import { useRenameOrder, useSidebarRename, type PrepareSidebarRename } from './SidebarRename';
import { SidebarListAnchor } from './SidebarListAnchor';
import { InboxList } from './Inbox';
import { InboxTabsButton } from './InboxTabs';
import {
  buildInboxModel,
  inboxGroupForSession,
  type InboxWaitingSignal,
} from '../lib/inbox';
import type { InterfaceLayout } from '../lib/preferences';
import {
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_MIN_WIDTH,
  clampSidebarWidth,
  loadSidebarWidth,
  maxSidebarWidthForViewport,
  saveSidebarWidth,
  sidebarWidthForKey,
} from '../lib/sidebarLayout';
import { MIN_WORKSPACE_DOCK_WIDTH } from '../lib/workspaceDock';
import { useWorkspaceDockLayout } from '../lib/workspaceDockLayout';
import {
  type CollapsedGroups,
  type InboxGroupKey,
  isGroupCollapsed,
  loadCollapsedGroups,
  resolveCollapsedGroups,
  saveCollapsedGroups,
  withGroupRevealed,
  withGroupToggled,
} from '../lib/sidebarCollapse';
import { NEW_THREAD_DRAFT_FALLBACK_TITLE, newThreadDraftPresentation } from '../lib/newThreadDraft';
import { draftDetailsForSession, type DraftCounts, type SessionAttachments } from '../lib/draftPresentation';

export type ShellPhase = 'loading' | 'setup' | 'ready';

/** T71: the in-progress ephemeral new-thread draft shown as one tree row. */
export interface SidebarNewThreadDraft extends DraftCounts {
  /** Draft text can be empty when only attachments or non-default choices started it. */
  text: string;
  /** Non-default selection labels for the tooltip (e.g. `Accept edits`). */
  flags: readonly string[];
  /** The ephemeral new-thread composer is the displayed workbench thread. */
  active: boolean;
  projectName: string;
}

/** Apply the resizable width to the document root (the CSS grid reads it). */
function applySidebarWidthVar(width: number): void {
  if (typeof document === 'undefined') return;
  document.documentElement.style.setProperty('--sidebar-width', `${width}px`);
}


const nativeMacTitlebar = typeof navigator !== 'undefined' && /Mac/.test(navigator.platform);
const isMacPlatform = typeof navigator !== 'undefined' && /Mac/i.test(navigator.userAgent);
/** Default hints; App passes the effective (rebound) hints as a prop. */
const DEFAULT_HINTS = shortcutHints(isMacPlatform);

function SidebarImpl({
  onOpenInboxTabs,
  inboxTabsDisabled,
  numberedTabs,
  tabSections,
  hints = DEFAULT_HINTS,
  ariaShortcuts,
  view,
  phase,
  sessions,
  overview = null,
  overviewLoading = false,
  overviewError = null,
  /** T66: `side` (default), `top` (no sidebar) or `inbox` (status-sorted rail). */
  layout = 'side',
  inboxNeedsAttentionOnly = false,
  /** T66: local composer drafts (`session:<id>` / `new`) for the Drafts group. */
  drafts = {},
  sessionAttachments,
  /** T66: root sessions waiting on a permission/question (Needs attention). */
  waitingSignals = [],
  /** T66: raw active-board sessions (children + archived included) for the Inbox. */
  allSessions,
  /** T66: the bare new-thread draft row was clicked. */
  onOpenNewThreadDraft,
  onOpenInboxArchive,
  onOpenInboxProject,
  onDismissRow,
  newThreadDraft = null,
  scope = 'current',
  projects = [],
  projectNames,
  pinnedIds,
  pinControls,
  archivedIds = [],
  unreadIds,
  mutedIds,
  hiddenIds = [],
  pendingDeletedIds = [],
  activeSessionId,
  runningSessionId = null,
  runningSessionIds = [],
  stoppingSessionIds = [],
  workspacePath,
  pendingSessionId,
  resyncing,
  locked,
  projectMenuOpen,
  projectDisabled,
  onOpenHome,
  onOpenSearch,
  onNewSession,
  onSearchClosedTabs,
  onOpenSettings,
  onSelectSession,
  onPrepareSidebarRename,
  onOpenProjectMenu,
  sessionMenuId,
  onOpenSessionMenu,
  onRetryOverview,
  onProjectContextMenu,
  reveal = null,
  reserveDock = false,
  onClosePreview,
}: {
  reserveDock?: boolean;
  onClosePreview?: () => void;
  /** Effective shortcut hints (follows user rebinds); defaults when omitted. */
  hints?: ShortcutHints;
  tabSections?: TabSectionControls;
  onOpenInboxTabs?: (anchor: HTMLButtonElement) => void;
  inboxTabsDisabled?: boolean;
  numberedTabs?: readonly { id: string; sessionId: string; createdAt: number | undefined }[];
  /** T50: effective `aria-keyshortcuts` per editable action (unbound omitted). */
  ariaShortcuts?: ShortcutAria;
  view: AppView;
  phase: ShellPhase;
  /** Active-workspace board sessions (visible list; children included). */
  sessions: readonly SessionDto[];
  /** Cross-workspace overview used by the All-projects scope (T62) and the Inbox (T66). */
  overview?: HomeOverview | null;
  overviewLoading?: boolean;
  overviewError?: string | null;
  /** T66: interface layout; `inbox` replaces the project rail with the Inbox groups. */
  layout?: InterfaceLayout;
  inboxNeedsAttentionOnly?: boolean;
  /** T66: local composer drafts for the Drafts group (default empty). */
  drafts?: Readonly<Record<string, string>>;
  /** T66: root sessions waiting on a permission/question (Needs attention). */
  waitingSignals?: readonly InboxWaitingSignal[];
  /** T66: raw active-board sessions; when omitted, `sessions` is used. */
  allSessions?: readonly SessionDto[];
  /** T66: click on the bare new-thread draft row. */
  onOpenNewThreadDraft?: () => void;
  onOpenInboxArchive?: ComponentProps<typeof InboxList>['onOpenInboxArchive'];
  onOpenInboxProject?: ComponentProps<typeof InboxList>['onOpenInboxProject'];
  onDismissRow?: DismissRow;
  /**
   * T71: the started ephemeral new-thread draft, or null when the New session
   * composer is untouched. Shown as one draft row in the rail and Inbox.
   */
  newThreadDraft?: SidebarNewThreadDraft | null;
  sessionAttachments?: SessionAttachments;
  /** T62: `all` groups every visible project; `current` lists the active one. */
  scope?: SidebarScope;
  /** Fallback project list from `list_projects` (when overview is absent). */
  projects?: readonly ProjectDto[];
  projectNames?: ProjectNames;
  /** Pinned top-level session ids (T20): shown first with a small pin icon. */
  pinnedIds: readonly string[];
  pinControls?: PinControls;
  /** Archived ids (T20): hidden from the All-projects overview rows. */
  archivedIds?: readonly string[];
  /** T31: manual/auto unread marks (suppressed on muted rows). */
  unreadIds: readonly string[];
  /** T31: muted session ids (subtle BellOff marker in the row). */
  mutedIds: readonly string[];
  /** T31: hidden ids — filtered out of cross-project overview rows. */
  hiddenIds?: readonly string[];
  /** T31: pending-delete ids — optimistically hidden in every group. */
  pendingDeletedIds?: readonly string[];
  activeSessionId: string | null;
  /**
   * T56: session whose turn is currently running (may be a different session
   * than the active/displayed one). Its row shows a spinner and stays
   * selectable to return to the live turn.
   */
  runningSessionId?: string | null;
  /** T70: every running session id (multiple concurrent turns). */
  runningSessionIds?: readonly string[];
  /** T78: running sessions with a targeted Stop in flight (shows Stopping…). */
  stoppingSessionIds?: readonly string[];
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
  onSearchClosedTabs?: ShowClosedSearch;
  onSelectSession: (sessionId: string) => void;
  onPrepareSidebarRename?: PrepareSidebarRename;
  /** Open the shared recent-project/scope menu anchored to the sidebar switcher. */
  onOpenProjectMenu: (anchor: HTMLElement) => void;
  /** Session whose row action menu is open (null when closed). */
  sessionMenuId: string | null;
  /** Open the row action menu anchored to its ⋯ button, or at a right-click
   *  pointer (same menu items + handlers as the ⋯ menu). */
  onOpenSessionMenu: (sessionId: string, anchor: HTMLElement, point?: ContextMenuPoint, pinMove?: PinGesture) => void;
  /** T62: retry a failed cross-workspace overview load (All-projects scope). */
  onRetryOverview?: () => void;
  /** T27: open the project-switcher context menu at the pointer. */
  onProjectContextMenu?: (anchor: HTMLElement, point: ContextMenuPoint) => void;
  /**
   * T89: after a Move session the App asks the rail to expand the target
   * project group (even when it was collapsed or only just appeared from the
   * refreshed overview) and scroll the moved row into view. One-shot per
   * `nonce`; `null`/omitted keeps the normal navigation reveal behavior.
   */
  reveal?: { path: string; sessionId: string; nonce: number } | null;
}) {
  // T71: remembered tree collapse (project groups + Inbox groups). `null`
  // means "no preference stored yet" → deterministic defaults applied once;
  // every toggle/reveal persists the full effective state.
  const [storedCollapse, setStoredCollapse] = useState<CollapsedGroups | null>(() =>
    loadCollapsedGroups(),
  );
  const asideRef = useRef<HTMLElement>(null);
  const lastRevealRef = useRef<{ sessionId: string | null; view: AppView }>({
    sessionId: onClosePreview ? activeSessionId : null,
    view: onClosePreview ? view : 'home',
  });
  const { room, scale } = useWorkspaceDockLayout(
    asideRef, onClosePreview ? 'preview' : 'sidebar', view === 'workbench' && phase === 'ready',
  );
  const available = Math.max(1, room - (reserveDock && !onClosePreview ? MIN_WORKSPACE_DOCK_WIDTH : 0));
  // Load the absolute preference once, including on a narrow first launch.
  // Only a deliberate resize commits a new width.
  const [desiredWidth, setDesiredWidth] = useState(() => loadSidebarWidth());
  const sidebarWidth = clampSidebarWidth(desiredWidth, available);
  const [resizing, setResizing] = useState(false);
  const dragRef = useRef<{
    handle: HTMLDivElement; pointerId: number; startX: number; startWidth: number; desired: number; width: number;
  } | null>(null);
  const renameOrder = useRenameOrder(sessions, workspacePath, activeSessionId);
  const model = useMemo(
    () =>
      buildSidebarModel({
        projects,
        overview,
        workspacePath,
        sessions: renameOrder.ordered,
        pinnedIds,
        archivedIds,
        hiddenIds,
        pendingDeletedIds,
        activeSessionId,
      }),
    [
      projects,
      overview,
      workspacePath,
      renameOrder.ordered,
      pinnedIds,
      archivedIds,
      hiddenIds,
      pendingDeletedIds,
      activeSessionId,
    ],
  );
  // The flat list for current-project scope is the same merged current group
  // (board list + any overview rows the board does not have yet). When there is
  // no workspace path at all, keep the legacy layout of whatever sessions exist.
  const currentGroup = model.groups.find((group) => group.isCurrent) ?? null;
  const projectPaths = useMemo(() => model.groups.map((group) => group.path), [model.groups]);
  const currentProjectPath = currentGroup?.path ?? '';
  // T71: effective collapse lists — stored preference when present, else the
  // deterministic defaults (active group expanded; non-current collapsed only
  // on a 4+ group rail; Inbox Archived collapsed).
  const effectiveCollapse = resolveCollapsedGroups(storedCollapse, {
    projectPaths,
    currentProjectPath,
  });
  const rows: readonly SidebarSessionRow[] = useMemo(() => {
    if (currentGroup) return currentGroup.rows;
    if (workspacePath.trim().length === 0) {
      return layoutSessions(sessions, pinnedIds).map((row) => ({
        ...row,
        workspacePath: '',
        projectName: 'No workspace',
      }));
    }
    return [];
  }, [currentGroup, workspacePath, sessions, pinnedIds]);
  const inboxMode = layout === 'inbox';
  const alias = projectNames?.get(workspacePath);
  const projectName = alias ?? workspaceBasename(workspacePath);
  const duplicateNames = useMemo(() => {
    const repeated = new Set<string>();
    if (!projectNames?.size) return repeated;
    const seen = new Set<string>();
    for (const group of model.groups) {
      const name = projectNames.get(group.path) ?? group.name;
      if (seen.has(name)) repeated.add(name);
      seen.add(name);
    }
    return repeated;
  }, [model.groups, projectNames]);
  // T71: the in-progress ephemeral new-thread draft row. Callers normally pass
  // the App-computed `newThreadDraft`; a caller that only passes `drafts` gets
  // the backwards-compatible T66 bare `new` draft while no session is open.
  const resolvedNewThreadDraft: SidebarNewThreadDraft | null = useMemo(() => {
    if (newThreadDraft !== null) return newThreadDraft;
    const legacyText = drafts.new ?? '';
    if (activeSessionId === null && legacyText.trim().length > 0) {
      return {
        text: legacyText,
        imageCount: 0,
        quoteCount: 0,
        flags: [],
        active: view === 'workbench',
        projectName,
      };
    }
    return null;
  }, [newThreadDraft, drafts, activeSessionId, view, projectName]);
  // T66: the Inbox merges the raw active board (including archived rows the
  // rail hides) with the cross-project overview and partitions by status.
  const inboxModel = useMemo(
    () =>
      inboxMode
        ? buildInboxModel({
            sessions: allSessions ?? sessions,
            overview,
            projects,
            projectNames,
            sessionAttachments,
            workspacePath,
            pinnedIds,
            archivedIds,
            unreadIds,
            mutedIds,
            hiddenIds,
            pendingDeletedIds,
            waiting: waitingSignals,
            needsAttentionOnly: inboxNeedsAttentionOnly,
            activeSessionId,
            runningSessionId,
            runningSessionIds: runningSessionIds.length > 0 ? runningSessionIds : undefined,
            drafts,
            // T71: the draft record is authoritative (text and/or non-default
            // choices); fall back to the legacy text-only rule when absent.
            newThreadDraft: resolvedNewThreadDraft?.text ?? (activeSessionId === null ? drafts.new ?? null : null),
            newThreadStarted: resolvedNewThreadDraft !== null,
            newThreadAttachments: resolvedNewThreadDraft,
            newThreadFlags: resolvedNewThreadDraft?.flags ?? [],
          })
        : null,
    [
      inboxMode,
      allSessions,
      sessions,
      overview,
      projects,
      projectNames,
      sessionAttachments,
      workspacePath,
      pinnedIds,
      archivedIds,
      unreadIds,
      mutedIds,
      hiddenIds,
      pendingDeletedIds,
      waitingSignals,
      inboxNeedsAttentionOnly,
      activeSessionId,
      runningSessionId,
      runningSessionIds,
      drafts,
      resolvedNewThreadDraft,
    ],
  );
  const isAllScope = !inboxMode && scope === 'all';
  const pending = pendingSessionId !== null || resyncing;
  const ready = phase === 'ready';
  const numbers = useTabHints(numberedTabs, tabSections?.isMac, !ready || inboxMode || locked);
  const sidebarSlots = useMemo(() => new Map(numberedTabs?.filter(tab => tab.createdAt !== undefined)
    .map(tab => [tab.sessionId, tab])), [numberedTabs]);
  const pins = useMemo(() => pinControls && !inboxMode && rows.length
    ? pinLayout(rows, pinControls.workspace, pinControls.owners, pinControls.folders, pinControls.order) : undefined,
  [rows, pinControls, inboxMode]);
  const pinDrag = usePinDrag(pinControls, pins?.targets, !ready || pending || locked, !!sessionMenuId);
  const scopeLabel = scope === 'current' && alias ? alias : sidebarScopeLabel(scope, model.projects, workspacePath);
  const canSwitchProject =
    ready && !projectDisabled && (workspacePath.trim().length > 0 || isAllScope);
  const newSessionBaseTitle = shortcutTitle(
    'New session',
    [hints.newSession, hints.newSessionAlt].filter((hint) => hint.length > 0).join(' or '),
  );
  // T66: the Inbox lists every project too, so New session says which active
  // workspace it will create in (T62 All-projects behaviour).
  const newSessionTitle =
    (isAllScope || inboxMode) && projectName !== 'No workspace'
      ? `${newSessionBaseTitle} — creates in ${projectName}`
      : newSessionBaseTitle;
  const showOverviewLoading = isAllScope && overviewLoading && overview === null;
  const showOverviewError = isAllScope && overviewError !== null;
  const overviewTruncated = isAllScope && overviewMayBeTruncated(overview);
  const resizerMax = maxSidebarWidthForViewport(available);

  // --- T71 resizable sidebar ------------------------------------------------
  useLayoutEffect(() => {
    if (!onClosePreview) applySidebarWidthVar(sidebarWidth);
  }, [sidebarWidth, onClosePreview]);

  useLayoutEffect(() => {
    const drag = dragRef.current;
    if (drag) endResize(drag.pointerId, true);
  }, [available, scale]);

  useEffect(
    () => () => {
      if (typeof document !== 'undefined') document.body.classList.remove('sidebar-resizing');
    },
    [],
  );

  function persistCollapse(next: CollapsedGroups): void {
    setStoredCollapse(next);
    saveCollapsedGroups(next);
  }

  function toggleProjectGroup(path: string): void {
    persistCollapse(withGroupToggled(effectiveCollapse, 'projects', path));
  }

  function toggleInboxGroup(id: InboxGroupKey): void {
    persistCollapse(withGroupToggled(effectiveCollapse, 'inbox', id));
  }

  // T71: remember navigation so a collapsed group auto-reveals only on an
  // actual navigation (session change or entering the workbench) — collapsing
  // the active group stays collapsed until the next navigation.
  useEffect(() => {
    const previous = lastRevealRef.current;
    lastRevealRef.current = { sessionId: activeSessionId, view };
    if (view !== 'workbench' || activeSessionId === null) return;
    const navigated = previous.sessionId !== activeSessionId || previous.view !== 'workbench';
    if (!navigated) return;
    let next = effectiveCollapse;
    if (inboxMode && inboxModel !== null) {
      const group = inboxGroupForSession(inboxModel, activeSessionId);
      if (group !== null && isGroupCollapsed(next, 'inbox', group)) {
        next = withGroupRevealed(next, 'inbox', group);
      }
    }
    const projectGroup = model.groups.find((group) =>
      group.rows.some((row) => row.session.id === activeSessionId),
    );
    if (projectGroup && isGroupCollapsed(next, 'projects', projectGroup.path)) {
      next = withGroupRevealed(next, 'projects', projectGroup.path);
    }
    if (next !== effectiveCollapse) persistCollapse(next);
    // `effectiveCollapse` is recomputed each render; only navigation changes
    // (plus the resulting collapse state) should re-run this effect.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [activeSessionId, view, inboxMode, inboxModel, model.groups]);

  // T89: reveal the target project group/session after a move. The target
  // group may only appear once the refreshed cross-project overview arrives,
  // so the request stays pending until the group exists; it is released once
  // the group is expanded and the row has been scrolled to (or when the group
  // exists but the row is filtered out of the rail, so a later user collapse
  // is never undone).
  const moveRevealRef = useRef<{ path: string; sessionId: string; nonce: number } | null>(null);
  const moveRevealHandledRef = useRef<number | null>(null);
  useEffect(() => {
    if (reveal === null) {
      moveRevealRef.current = null;
      moveRevealHandledRef.current = null;
      return;
    }
    if (moveRevealHandledRef.current !== reveal.nonce) {
      moveRevealHandledRef.current = reveal.nonce;
      moveRevealRef.current = { ...reveal };
    }
    const pending = moveRevealRef.current;
    if (pending === null) return;
    if (inboxMode) {
      // Inbox groups are status-based, not project-based; nothing to expand.
      moveRevealRef.current = null;
      return;
    }
    const group = model.groups.find((entry) => entry.path === pending.path);
    if (group === undefined) return;
    if (isGroupCollapsed(effectiveCollapse, 'projects', group.path)) {
      persistCollapse(withGroupRevealed(effectiveCollapse, 'projects', group.path));
      return;
    }
    const root = asideRef.current;
    if (root !== null) {
      const row = root.querySelector<HTMLElement>(
        `.session-row[data-session-id="${pending.sessionId}"]`,
      );
      if (row && typeof row.scrollIntoView === 'function') {
        row.scrollIntoView({ block: 'nearest' });
      }
    }
    moveRevealRef.current = null;
    // `moveRevealRef` is a guard ref; reveal requests change on a new nonce.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [reveal, model.groups, effectiveCollapse, inboxMode]);

  // T71: keep the selected row in view when navigation reveals/reflows a group.
  const collapseKey = `${effectiveCollapse.projects.join('\u0000')}|${effectiveCollapse.inbox.join('\u0000')}`;
  useEffect(() => {
    if (view !== 'workbench' || activeSessionId === null) return;
    const root = asideRef.current;
    if (root === null) return;
    const row = root.querySelector<HTMLElement>(
      `.session-row[data-session-id="${activeSessionId}"], .inbox-row[data-session-id="${activeSessionId}"]`,
    );
    if (row && typeof row.scrollIntoView === 'function') {
      row.scrollIntoView({ block: 'nearest' });
    }
  }, [activeSessionId, view, collapseKey]);

  // T71: keep the New thread draft row in view when it appears or becomes the
  // displayed thread (a long/scrolled rail would otherwise hide it at the top).
  const draftRowShown = resolvedNewThreadDraft !== null;
  const draftRowActive = resolvedNewThreadDraft?.active === true;
  useEffect(() => {
    if (!draftRowShown || view !== 'workbench') return;
    const root = asideRef.current;
    if (root === null) return;
    const row = root.querySelector<HTMLElement>('[data-testid="sidebar-new-thread-draft-row"]');
    if (row && typeof row.scrollIntoView === 'function') {
      row.scrollIntoView({ block: 'nearest' });
    }
  }, [draftRowShown, draftRowActive, view, collapseKey]);

  function handleResizePointerDown(event: ReactPointerEvent<HTMLDivElement>): void {
    if (event.button !== 0 || dragRef.current || event.isPrimary === false) return;
    event.preventDefault();
    const pointerId = event.pointerId ?? 0;
    dragRef.current = {
      handle: event.currentTarget, pointerId, startX: event.clientX, startWidth: sidebarWidth,
      desired: desiredWidth, width: sidebarWidth,
    };
    try {
      event.currentTarget.setPointerCapture?.(pointerId);
    } catch {
      // jsdom/older engines: pointer capture is an enhancement, not required.
    }
    setResizing(true);
    if (typeof document !== 'undefined') document.body.classList.add('sidebar-resizing');
  }

  function handleResizePointerMove(event: ReactPointerEvent<HTMLDivElement>): void {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== (event.pointerId ?? 0)) return;
    const next = clampSidebarWidth(drag.startWidth + (event.clientX - drag.startX) / scale, available);
    drag.width = next;
    setDesiredWidth(next);
    if (!onClosePreview) applySidebarWidthVar(next);
  }

  function finishResize(event: ReactPointerEvent<HTMLDivElement>): void {
    endResize(event.pointerId ?? 0, event.type !== 'pointerup');
  }

  function endResize(pointerId: number, cancel: boolean): void {
    const drag = dragRef.current;
    if (!drag || drag.pointerId !== pointerId) return;
    dragRef.current = null;
    try {
      drag.handle.releasePointerCapture?.(pointerId);
    } catch {
      // no active capture — nothing to release.
    }
    setResizing(false);
    if (typeof document !== 'undefined') document.body.classList.remove('sidebar-resizing');
    if (cancel || drag.width === drag.startWidth) {
      setDesiredWidth(drag.desired);
      if (!onClosePreview) applySidebarWidthVar(clampSidebarWidth(drag.desired, available));
    } else saveSidebarWidth(drag.width);
  }

  function resetSidebarWidth(): void {
    setDesiredWidth(SIDEBAR_DEFAULT_WIDTH);
    saveSidebarWidth(SIDEBAR_DEFAULT_WIDTH);
  }

  function handleResizeKeyDown(event: ReactKeyboardEvent<HTMLDivElement>): void {
    if (dragRef.current) return;
    const next = sidebarWidthForKey(sidebarWidth, event.key, {
      shiftKey: event.shiftKey,
      viewportWidth: available,
    });
    if (next === null) return;
    event.preventDefault();
    event.stopPropagation();
    if (next === sidebarWidth) return;
    setDesiredWidth(next);
    saveSidebarWidth(next);
  }

  // T70: any running session's row shows the spinner (multiple turns allowed).
  const runningIdSet = new Set(
    runningSessionIds.length > 0
      ? runningSessionIds
      : runningSessionId !== null
        ? [runningSessionId]
        : [],
  );
  const stoppingIdSet = new Set(stoppingSessionIds);
  // Share the current membership across projects, folded groups and pin
  // folders. Keep the ordered lists for layout and range gestures.
  const pinnedIdSet = new Set(pinnedIds);
  const mutedIdSet = new Set(mutedIds);
  const unreadIdSet = new Set(unreadIds);
  const collapsedProjects = new Set(effectiveCollapse.projects);
  const recentControls = indexSectionControls(tabSections, 'recent');

  function recentRows(entries: readonly SidebarSessionRow[]) {
    const keep = (row: SidebarSessionRow) => row.session.id === activeSessionId || runningIdSet.has(row.session.id);
    const unread = (row: SidebarSessionRow) => unreadIdSet.has(row.session.id) && !mutedIdSet.has(row.session.id);
    const render = (list: readonly SidebarSessionRow[]) => sectionRecent(list, recentControls, keep, unread, renderRow);
    if (!pinControls || !pins || entries !== rows) return render(entries);
    const { blocks } = pins;
    if (blocks.length === 1 && !blocks[0]!.folder) return render(blocks[0]!.rows);
    return blocks.map(({ folder, rows: members }, index) => {
      if (!folder) return <Fragment key={'loose:' + index}>{render(members)}</Fragment>;
      // Retain complete families for active, pending and running workers.
      const shown = new Set(members.filter((row) => keep(row) || row.session.id === pendingSessionId)
        .map((row) => row.rootId));
      const visible = folder.collapsed ? members.filter((row) => shown.has(row.rootId)) : members;
      const status = pinActivity(folder, members, {
        owners: pinControls.owners, active: activeSessionId, running: runningIdSet, stopping: stoppingIdSet,
        muted: mutedIdSet, unread: unreadIdSet, waiting: pinControls.waiting, failures: pinControls.failures,
      });
      return <Fragment key={'pins:' + folder.id}>
        <PinFolderHeader controls={pinControls} folder={folder}
          count={members.filter((row) => !row.isChild).length}
          active={members.some((row) => row.session.id === activeSessionId)}
          running={members.filter((row) => runningIdSet.has(row.session.id)).length}
          unread={status.unread} mark={status.mark} />
        {visible.length > 0 && <div className="pin-folder-members">{render(visible)}</div>}
      </Fragment>;
    });
  }

  // Section order, selection and gesture ownership may change even if all
  // displayed fields are identical. Publish only the latest committed actions.
  // A replaced chat (including a reused UUID) gets a different row identity.
  const rowActions = useRef<SidebarSessionActions | null>(null);
  const rowHandlers = new Map<string, SectionRowProps['handle']>();
  const rename = useSidebarRename(ready && !resyncing && !locked && !projectMenuOpen && !sessionMenuId &&
    !tabSections?.selection && !onClosePreview && layout === 'side' ? onPrepareSidebarRename : undefined);
  const dismissRow = !ready || pending || locked || projectMenuOpen || sessionMenuId ||
    tabSections?.selection ? undefined : onDismissRow;
  useLayoutEffect(() => {
    rowActions.current = {
      handlers: rowHandlers,
      rename,
      dismiss: dismissRow,
      select: (id) => {
        onClosePreview?.();
        onSelectSession(id);
      },
      openMenu: (id, movable, anchor, point) => {
        const gesture = movable && pinDrag.prepare(id, anchor);
        if (gesture) onOpenSessionMenu(id, anchor, point, gesture);
        else if (point) onOpenSessionMenu(id, anchor, point);
        else onOpenSessionMenu(id, anchor);
      },
    };
    return () => { rowActions.current = null; };
  });
  const now = Date.now();

  function renderRow(row: SidebarSessionRow, pick: SectionRowProps) {
    const active = view === 'workbench' && row.session.id === activeSessionId;
    const loading = row.session.id === pendingSessionId;
    const title = sessionTitle(row.session);
    const menuOpen = sessionMenuId === row.session.id;
    const pinned = !row.isChild && pinnedIdSet.has(row.session.id);
    const movable = pinned && ready && !pending && !locked && !pinControls?.blocked &&
      row.workspacePath === pinControls?.workspace && pins?.targets.has(row.session.id);
    const muted = mutedIdSet.has(row.session.id);
    const unread = !row.isChild && unreadIdSet.has(row.session.id) && !muted;
    const running = runningIdSet.has(row.session.id);
    const stopping = running && stoppingIdSet.has(row.session.id);
    const label = projectNames?.get(row.workspacePath) ?? row.projectName;
    const projectSuffix = isAllScope && label.length ? ' · ' + label : '';
    const { session: { id, created_at, parent_id }, workspacePath: path } = row;
    const attachments = path === workspacePath && draftDetailsForSession(sessionAttachments, path, row.session);
    const draftSuffix = attachments ? ' · Draft · ' + attachments.label : '';
    const identity = JSON.stringify([path, id, created_at, parent_id]);
    rowHandlers.set(identity, pick.handle);
    const slot = path === workspacePath && !row.isChild ? sidebarSlots.get(id) : undefined;
    const tabId = !pending && slot?.createdAt === created_at ? slot?.id : undefined;
    return (
      <SidebarSession
        key={identity}
        digit={tabId ? numbers.digit(tabId) : undefined}
        shortcut={tabId ? numbers.shortcut(tabId) : undefined}
        identity={identity}
        editing={active && !loading && !running && !row.isChild && rename.editing?.identity === identity
          ? rename.editing : undefined}
        createdAt={created_at}
        actions={rowActions}
        id={id}
        path={path}
        title={title}
        detail={loading ? 'Opening…' : sessionMeta(row.session, now) + projectSuffix + draftSuffix}
        child={row.isChild}
        depth={row.depth}
        active={active}
        loading={loading}
        disabled={!ready || pending || locked}
        menuOpen={menuOpen}
        pinned={pinned}
        movable={movable}
        muted={muted}
        unread={unread}
        running={running}
        stopping={stopping}
        mark={pick.mark}
        {...pick.attributes}
        {...pinDrag.rowProps(id)}
      />
    );
  }

  /** T71: one quiet "New thread" draft row (text / staged content / choices). */
  function renderNewThreadDraftRow() {
    if (resolvedNewThreadDraft === null) return null;
    const presentation = newThreadDraftPresentation(resolvedNewThreadDraft);
    const detailText = presentation.detail.length > 0 ? ` · ${presentation.detail}` : '';
    const draftText = presentation.title === NEW_THREAD_DRAFT_FALLBACK_TITLE
      ? '' : ` — ${NEW_THREAD_DRAFT_FALLBACK_TITLE}`;
    const name = alias ?? resolvedNewThreadDraft.projectName;
    const projectText = name && (alias || name !== 'No workspace') ? ` · ${name}` : '';
    const label = `${presentation.title}${detailText}${draftText}${projectText}`;
    return (
      <div
        className="session-row-wrap new-thread-draft-wrap"
        data-testid="sidebar-new-thread-draft"
        data-draft-key="new"
      >
        <button
          type="button"
          className={`nav-item session-row new-thread-draft-row${
            resolvedNewThreadDraft.active ? ' is-active' : ''
          }`}
          aria-current={resolvedNewThreadDraft.active ? 'true' : undefined}
          aria-label={label}
          aria-description="Open the draft"
          data-testid="sidebar-new-thread-draft-row"
          data-draft-key="new"
          title={`${label} · click to open the draft`}
          disabled={!ready || pending || locked}
          {...middleClose(workspacePath, resolvedNewThreadDraft.active && dismissRow
            ? () => dismissRow({ id: null, workspace: workspacePath }) : undefined)}
          onClick={() => {
            onClosePreview?.();
            (onOpenNewThreadDraft ?? onNewSession)();
          }}
        >
          <span className="session-row-icon" aria-hidden="true">
            <FileText size={14} />
          </span>
          <span className="session-row-title">{presentation.title}</span>
          <span className="session-row-draft-tag">Draft</span>
        </button>
      </div>
    );
  }

  const newSessionButton = (
    <button
      type="button"
      className="nav-item sidebar-nav-item new-session-item"
      aria-keyshortcuts={ariaShortcuts?.newSession}
      onClick={onNewSession}
      {...closedSearchTrigger(onSearchClosedTabs)}
      disabled={!ready || pending || locked}
      title={newSessionTitle}
    >
      <Plus size={16} strokeWidth={1.8} aria-hidden="true" />
      <span>New session</span>
      {hints.newSession.length > 0 && (
        <span className="nav-item-aside">{hints.newSession}</span>
      )}
    </button>
  );

  return (
    <aside
      ref={asideRef}
      id="app-sidebar"
      onPointerDownCapture={rename.editing ? renameOrder.start : undefined}
      className="app-sidebar"
      aria-label={onClosePreview ? 'Sidebar preview' : 'Navigation, projects and sessions'}
      data-sidebar-preview={onClosePreview ? 'true' : undefined}
      style={onClosePreview ? { width: sidebarWidth } : undefined}
      data-project-scope={scope}
      data-layout={layout}
      data-inbox-layout={inboxMode ? 'true' : undefined}
      data-resizing={resizing ? 'true' : undefined}
    >
      {onClosePreview ? (
        <div className="sidebar-preview-header">
          <span>Sidebar preview</span>
          <button type="button" className="icon-button" aria-label="Close sidebar preview"
            title="Close sidebar preview" onClick={() => onClosePreview()}>
            <X size={15} aria-hidden="true" />
          </button>
        </div>
      ) : (<>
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
        <ApplicationMenuButton />
      </div>
      </>)}
      <nav aria-label={onClosePreview ? 'Projects and sessions' : 'Primary navigation'} className="sidebar-nav">
        {!onClosePreview && (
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
          {inboxMode && onOpenInboxTabs ? (
            <div className="inbox-session-tools">
              {newSessionButton}
              <InboxTabsButton disabled={!ready || pending || locked || !!inboxTabsDisabled} onOpen={onOpenInboxTabs} />
            </div>
          ) : newSessionButton}
        </div>
        )}

        {ready && (
          <button
            type="button"
            className="project-switcher sidebar-project-switcher"
            aria-haspopup="menu"
            aria-expanded={projectMenuOpen}
            aria-controls={projectMenuOpen ? PROJECT_MENU_ID : undefined}
            aria-label={
              isAllScope
                ? `Switch project. Showing all projects. Current project: ${projectName}`
                : `Switch project. Current project: ${projectName}`
            }
            title={
              isAllScope
                ? `Showing sessions from every project. Current workspace: ${
                    workspacePath || 'No workspace'
                  } — ${shortcutTitle('switch project', hints.projectSwitch)}`
                : workspacePath
                  ? `${workspacePath} — ${shortcutTitle('switch project', hints.projectSwitch)}`
                  : 'No workspace'
            }
            disabled={!canSwitchProject}
            data-project-scope={scope}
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
            {isAllScope ? (
              <Folders size={15} strokeWidth={1.7} aria-hidden="true" />
            ) : (
              <ProjectIcon path={workspacePath} size={15} />
            )}
            <span className="project-switcher-name" data-testid="project-scope-label">
              {scopeLabel}
            </span>
            <ChevronsUpDown size={13} aria-hidden="true" />
          </button>
        )}

        {!inboxMode && (
          <div
            className="session-section-label"
            aria-hidden={
              (isAllScope ? model.groups.length === 0 : rows.length === 0) ? 'true' : undefined
            }
          >
            Session
          </div>
        )}
        <SidebarListAnchor sidebar={asideRef} revision={inboxModel ?? model} resyncing={resyncing}
          blocked={!ready || resizing || locked || projectMenuOpen || sessionMenuId !== null || pendingSessionId !== null}
          scope={JSON.stringify([workspacePath, scope, layout, view, activeSessionId, collapseKey, reveal?.nonce,
            draftRowShown, draftRowActive])}>
        {inboxMode && inboxModel !== null ? (
          <InboxList
            model={inboxModel}
            compactDrafts={sidebarWidth < 280}
            view={view}
            ready={ready}
            locked={locked}
            pending={pending}
            activeSessionId={activeSessionId}
            pendingSessionId={pendingSessionId}
            sessionMenuId={sessionMenuId}
            stoppingSessionIds={stoppingSessionIds}
            overviewLoading={overviewLoading}
            overviewError={overviewError}
            overviewTruncated={overviewMayBeTruncated(overview)}
            onSelectSession={onSelectSession}
            onOpenInboxArchive={onOpenInboxArchive}
            onOpenInboxProject={onOpenInboxProject}
            onOpenNewThreadDraft={onOpenNewThreadDraft ?? onNewSession}
            onDismissRow={dismissRow}
            onOpenSessionMenu={onOpenSessionMenu}
            onRetryOverview={onRetryOverview}
            collapsedGroups={effectiveCollapse.inbox}
            onToggleGroup={toggleInboxGroup}
          />
        ) : (
        <div
          className="session-list"
          role="region"
          {...pinDrag.listProps}
          aria-label={isAllScope ? 'Sessions across all projects' : 'Current project sessions'}
          aria-busy={isAllScope && overviewLoading && overview !== null ? 'true' : undefined}
        >
          <span className="sr-only" aria-live="polite" aria-atomic="true">{pinDrag.announcement}</span>
          {renderNewThreadDraftRow()}
          <GroupSelected controls={tabSections} surface="recent" />
          {isAllScope ? (
            <>
              {model.groups.length === 0 ? (
                <p className="sidebar-empty">
                  {ready
                    ? showOverviewLoading
                      ? 'Loading projects…'
                      : 'No sessions yet.'
                    : phase === 'setup'
                      ? 'No sessions yet.'
                      : 'Reading sessions…'}
                </p>
              ) : (
                <div className="session-groups">
                  {model.groups.map((group, index) => {
                    const hasActive = group.rows.some((row) => row.session.id === activeSessionId);
                    // T71: any group — including the one holding the active
                    // session — can collapse; navigation auto-reveals it again
                    // (the header then shows a quiet active indicator).
                    const name = projectNames?.get(group.path) ?? group.name;
                    const duplicate = duplicateNames.has(name);
                    const collapsed = collapsedProjects.has(group.path);
                    const listId = `sidebar-group-list-${index}`;
                    const activeHidden = collapsed && hasActive;
                    const countLabel = `${group.sessionCount} visible session${
                      group.sessionCount === 1 ? '' : 's'
                    }${
                      group.totalCount > group.sessionCount
                        ? ` of ${group.totalCount} total`
                        : ''
                    }`;
                    return (
                      <section
                        key={group.path}
                        className={`session-group${group.isCurrent ? ' is-current' : ''}${
                          collapsed ? ' is-collapsed' : ''
                        }`}
                        data-project-path={group.path}
                        role="group"
                        data-testid="sidebar-project-group"
                        aria-label={name + ' sessions' + (duplicate ? ' in ' + group.path : '')}
                      >
                        <div className="session-group-head">
                          <button
                            type="button"
                            className="session-group-toggle"
                            aria-expanded={!collapsed}
                            aria-controls={collapsed ? undefined : listId}
                            title={`${group.path} — ${
                              group.isCurrent ? 'Current project' : 'Project'
                            } (${collapsed ? 'expand' : 'collapse'})${
                              activeHidden ? ' · active session inside' : ''
                            }`}
                            data-testid={`sidebar-group-toggle-${group.path}`}
                            onClick={() => toggleProjectGroup(group.path)}
                          >
                            {collapsed ? (
                              <ChevronRight size={12} aria-hidden="true" />
                            ) : (
                              <ChevronDown size={12} aria-hidden="true" />
                            )}
                            <ProjectIcon path={group.path} size={13} />
                            {duplicate ? <span className="session-group-label">
                              <span className="session-group-name">{name}</span>
                              <bdi dir="ltr">{group.path}</bdi>
                            </span> : <span className="session-group-name">{name}</span>}
                            {group.isCurrent && (
                              <span className="session-group-current">Current</span>
                            )}
                            {activeHidden && (
                              <span
                                className="session-group-active-dot"
                                data-testid="sidebar-group-active-indicator"
                                aria-hidden="true"
                                title="Active session in this group"
                              />
                            )}
                            <span className="session-group-count" title={countLabel}>
                              {group.sessionCount}
                            </span>
                          </button>
                        </div>
                        {!collapsed && (
                          <div
                            className="session-group-rows"
                            id={listId}
                            data-testid={`sidebar-group-rows-${group.path}`}
                          >
                            {group.rows.length === 0 ? (
                              <p className="sidebar-empty sidebar-group-empty">No sessions yet.</p>
                            ) : (
                              recentRows(group.rows)
                            )}
                          </div>
                        )}
                      </section>
                    );
                  })}
                </div>
              )}
              {showOverviewLoading && model.groups.length > 0 && (
                <p className="sidebar-empty sidebar-overview-status" role="status">
                  <Loader2 size={12} className="spin" aria-hidden="true" />
                  Loading projects…
                </p>
              )}
              {showOverviewError && (
                <div className="sidebar-overview-error" role="alert">
                  <span>Couldn’t load other projects.</span>
                  {onRetryOverview && (
                    <button
                      type="button"
                      className="button button-quiet sidebar-overview-retry"
                      onClick={onRetryOverview}
                    >
                      Retry
                    </button>
                  )}
                </div>
              )}
              {overviewTruncated && (
                <p className="sidebar-overview-note">
                  Showing the 200 most recent sessions across projects. Pick a project for its full
                  list.
                </p>
              )}
            </>
          ) : rows.length === 0 ? (
            <p className="sidebar-empty">
              {ready
                ? 'No sessions yet.'
                : phase === 'setup'
                  ? 'No sessions yet.'
                  : 'Reading sessions…'}
            </p>
          ) : (
            recentRows(rows)
          )}
        </div>
        )}
        </SidebarListAnchor>
      </nav>
      {!onClosePreview && (<>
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
      {/* T71: real right-edge resize separator — pointer drag (capture), keyboard
          ←/→ (±16px, Shift ±48px), Home/End, double-click resets to 208px. */}
      <div
        className={`sidebar-resizer${resizing ? ' is-dragging' : ''}`}
        role="separator"
        aria-orientation="vertical"
        aria-label="Resize sidebar"
        aria-controls="app-sidebar"
        aria-valuemin={SIDEBAR_MIN_WIDTH}
        aria-valuemax={resizerMax}
        aria-valuenow={sidebarWidth}
        aria-valuetext={`${sidebarWidth} pixels`}
        data-testid="sidebar-resizer"
        tabIndex={0}
        title="Drag to resize sidebar — double-click to reset (208px)"
        onPointerDown={handleResizePointerDown}
        onPointerMove={handleResizePointerMove}
        onPointerUp={finishResize}
        onPointerCancel={finishResize}
        onLostPointerCapture={finishResize}
        onDoubleClick={resetSidebarWidth}
        onKeyDown={handleResizeKeyDown}
      />
      </>)}
    </aside>
  );
}

/** Memoized: streaming transcript deltas do not change sessions/selection. */
export const Sidebar = memo(SidebarImpl);
Sidebar.displayName = 'Sidebar';
