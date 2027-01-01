// OpenCode-style app-wide command palette (T5.2): one centered compact dialog
// (~640px) with a search field, a Commands section of everyday actions (with
// platform shortcut hints at the right, disabled context-dependent commands),
// a T69 Files section (debounced `search_workspace_files` for the current
// workspace, bounded, stale responses ignored) and a Recent sessions section
// across every project (title, project, time). Focus stays in the combobox
// input; ArrowUp/Down wrap (skipping disabled), Enter runs the active row
// (command, opens the file viewer, or opens a session), Home/End jump,
// Escape/click-away dismiss. The App shell owns the previous-focus anchor and
// restores it on dismiss.
import { ProjectIcon } from './ProjectIcon';
import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import type { KeyboardEvent as ReactKeyboardEvent } from 'react';
import {
  Activity,
  Archive,
  ArchiveRestore,
  ArrowLeft,
  ArrowLeftRight,
  Bot,
  Check,
  ChevronDown,
  ChevronLeft,
  ChevronRight,
  Clock3,
  Command,
  Copy,
  FolderSearch,
  Library,
  LockKeyhole,
  PanelLeft,
  Paperclip,
  Pause,
  Play,
  RefreshCw,
  RotateCcw,
  ShieldCheck,
  Square,
  ZoomIn,
  ZoomOut,
  ArrowRight,
  Plug,
  KeyRound,
  ArrowDown,
  ArrowUp,
  ArrowDownToLine,
  ArrowUpToLine,
  CornerDownLeft,
  Cpu,
  FileDiff,
  FileDown,
  FileJson,
  FileText,
  FileUp,
  FolderOpen,
  FolderTree,
  Globe2,
  Gauge,
  GitBranch,
  GitFork,
  Home,
  MessageSquare,
  ListChecks,
  Target,
  Minimize2,
  Pencil,
  Sparkles,
  Plus,
  Redo2,
  Search,
  Settings as SettingsIcon,
  AppWindow,
  TextCursorInput,
  Trash2,
  Type,
  Undo2,
  PanelRight,
  SquareTerminal,
  X,
  Zap,
} from 'lucide-react';
import { focusFilterField } from '../lib/filterField';
import { optionInView, SCROLLED_AWAY } from '../lib/optionVisibility';
import {
  ariaKeyshortcuts, chordFromEvent, detectMacPlatform, effectiveKeymap, producesLayoutText,
  PROJECT_HOME_CHORD, projectHomeShortcutAvailable,
  projectFolderShortcut, resolveKeymapAction, type EffectiveKeymap,
} from '../lib/keymap';
import { pickerAliases } from '../lib/pickerNavigation';
import { blockedOverlay } from '../lib/shortcutSequence';
import { getContextMenuRequest } from './ContextMenu';
import { useShortcutSequence } from './ShortcutSequence';
import { useWorkspaceFileSearch } from '../lib/workspaceFileSearch';
import type { HomeOverview, HomeSession, WorkspaceFileMatch } from '../contract';
import { partialArchiveHistory, useProjectChats, type PaletteInventory, type ProjectDrill } from '../lib/paletteProject';
import { paletteWorktrees, type CheckoutResult, type PaletteCheckouts } from '../lib/paletteWorktrees';
import { PaletteWorktrees } from './PaletteWorktrees';
import { projectChoices, projectInput, projectOptions, projectToken, type ProjectInput } from '../lib/quickProject';
import { projectRoot } from '../lib/projectQuery';
import type { SidebarProject } from '../lib/sidebarProjects';
import {
  defaultScopeKeys, edgeScope, quickArchiveOwner, quickMessageKey, SCOPE_LABELS, stepScope, type QuickScope,
} from '../lib/quickSwitch';
import { useQuickMessages } from '../lib/quickSwitchMessages';
import type { SearchTarget } from '../lib/search';
import { quickSessionLabels, usePaletteSessions, useQuickSwitchRows } from '../lib/quickSwitchRows';
import { QUICK_RESULTS, quickScopeId, QuickSwitchTabs, SCOPE_KEYS } from './QuickSwitchTabs';
import {
  PALETTE_FILE_DEBOUNCE_MS,
  PALETTE_FILE_LIMIT,
  boundPaletteFiles,
  firstSelectableIndex,
  isPaletteEntrySelectable,
  movePaletteIndex,
  movePaletteSection,
  paletteMove,
  paletteSectionStarts,
  paletteEntryKey,
  paletteResults,
  type PaletteCommandId,
  type PaletteScope,
  type PaletteMode,
  type PaletteGroup,
  type PaletteCommand,
  type PaletteEntry,
} from '../lib/palette';
import { formatRelativeTime } from '../lib/format';
import { fileQueryPosition, fileQueryTarget } from '../lib/files';
import { exactFileRows, fullFileQuery } from '../lib/fileQueryPath';
import { validFileResults } from '../lib/fileFilterNavigation';
import type { SettingHit } from '../lib/settingsSearch';
import { HOME_SESSION_LIMIT, homeSessionProject, homeSessionTitle } from '../lib/home';
import { parseSessionReference } from '../lib/sessionReference';
import { parseSessionMention } from '../lib/sessionMentions';
import type { ClosedHit } from '../lib/closedTabs';
import type { WorkerChoice } from '../lib/workerTranscript';

function boundCommand(id: PaletteCommandId) {
  return id === 'save-session-opencode' || id === 'search-queue' || id === 'reload-workspace' || id === 'toggle-compaction' ||
    id === 'collapse-group' || id === 'jump-message' ||
    id === 'previous-message' || id === 'next-message' || id === 'first-user-message' || id === 'last-user-message';
}

const COMMAND_ICONS: Record<PaletteCommandId, typeof Plus> = {
  'add-file-selection': FileText,
  'search-commands': Command,
  'select-project': FolderSearch,
  'select-draft-workspace': GitFork,
  'cycle-draft-workspace': ArrowLeftRight,
  'choose-draft-branch': GitBranch,
  'open-folder': FolderOpen,
  'open-home': FolderOpen,
  'archived-sessions': Archive,
  'copy-session-id': Copy,
  'copy-project': Copy,
  'archive-session': Archive,
  'unarchive-session': ArchiveRestore,
  'move-session': ArrowLeftRight,
  'toggle-sidebar': PanelLeft,
  'previous-tab': ChevronLeft,
  'next-tab': ChevronRight,
  'close-session-tab': X,
  'reopen-tab': RotateCcw,
  'search-closed-tabs': Search,
  'snoozed-tabs': Clock3,
  'undo-tab-section': Undo2,
  'redo-tab-section': Redo2,
  'zoom-in': ZoomIn,
  'zoom-out': ZoomOut,
  'zoom-reset': RotateCcw,
  'cycle-text-rendering': Type,
  'open-artifacts': Library,
  'inspect-diagnostics': Activity,
  'save-diagnostics': FileDown,
  'export-logs': FileDown,
  'open-diagnostics': FileUp,
  'cycle-agent': Bot,
  'reverse-cycle-agent': Bot,
  'attach-file': Paperclip,
  'attach-reference': FolderSearch,
  'stop-prompt': Square,
  'background-shells': SquareTerminal,
  'side-question': MessageSquare,
  'show-working-plan': ListChecks,
  'manage-goal': Target,
  'pause-goal': Pause,
  'resume-goal': Play,
  'clear-goal': Trash2,
  'view-context-usage': Gauge,
  'toggle-compaction': Minimize2,
  'collapse-group': Minimize2,
  'workspace-stats': Activity,
  'session-jobs': Activity,
  'manage-secrets': LockKeyhole,
  'workspace-auto-accept': ShieldCheck,
  'toggle-auto-accept': ShieldCheck,
  'go-back': ArrowLeft,
  'go-forward': ArrowRight,
  'manage-mcp': Plug,
  'manage-providers': KeyRound,
  'new-session': Plus,
  'resume-previous-chat': RotateCcw,
  home: Home,
  'search-sessions': Search,
  'find-in-session': Search,
  'open-file': FileText,
  'toggle-files': FolderTree,
  'toggle-dock': PanelRight,
  'panel-chat-only': MessageSquare,
  'panel-split': PanelRight,
  'panel-full': Square,
  'panel-overlay': MessageSquare,
  'expand-review': ArrowLeftRight,
  'worker-sessions': GitBranch,
  'worker-parent': ArrowUp,
  'worker-root': Home,
  'worker-previous': ArrowUp,
  'worker-next': ArrowDown,
  'previous-session': ArrowUp,
  'next-session': ArrowDown,
  'previous-unseen': ArrowUp,
  'next-unseen': ArrowDown,
  'jump-message': MessageSquare,
  'search-queue': Search,
  'previous-message': ArrowUp,
  'next-message': ArrowDown,
  'first-user-message': ArrowUpToLine,
  'last-user-message': ArrowDownToLine,
  'open-project': FolderOpen,
  settings: SettingsIcon,
  'settings-window': AppWindow,
  'new-chat-window': AppWindow,
  'chat-window': AppWindow,
  'reopen-window': RotateCcw,
  'rename-session': Pencil,
  'generate-title': Sparkles,
  'export-session': FileJson,
  'save-session-export': FileDown,
  'save-session-markdown': FileText,
  'save-session-opencode': FileJson,
  'import-session': FileUp,
  'import-opencode': FileUp,
  'import-opencode-files': FileUp,
  'fork-session': GitFork,
  'fork-prompt': GitFork,
  'delete-session': Trash2,
  'undo-turn': Undo2,
  'undo-turn-keep-files': Undo2,
  'redo-turn': Redo2,
  undo: Undo2,
  redo: Redo2,
  'toggle-inspector': PanelRight,
  review: FileDiff,
  browser: Globe2,
  'toggle-terminal': SquareTerminal,
  'new-terminal': SquareTerminal,
  compact: Minimize2,
  'reload-workspace': RefreshCw,
  'open-model': Cpu,
  'cycle-variant': Gauge,
  'fast-mode': Zap,
  'cycle-speed': Gauge,
  'focus-composer': TextCursorInput,
  'prompt-mode-toggle': SquareTerminal,
  'prompt-mode-shell': SquareTerminal,
  'prompt-mode-normal': TextCursorInput,
  'model-preset-1': Cpu,
  'model-preset-2': Cpu,
  'model-preset-3': Cpu,
  'model-preset-4': Cpu,
  'model-preset-5': Cpu,
  'model-preset-6': Cpu,
  'model-preset-7': Cpu,
  'model-preset-8': Cpu,
  'model-preset-9': Cpu,
};

const LISTBOX_ID = 'command-palette-listbox';
// null allows the first match to be selected. Scrolling it out of view
// must not hand Enter to that default, even after a results refresh.
type PaletteSelection = string | null | typeof SCROLLED_AWAY;
type ArchiveChoice = { generation: object; index: number; row: HomeSession; key: string; title: HomeSession['title'] };

// A session ID can reappear in a refreshed inventory. Keep the row's visible
// DOM identity stable without transferring an explicit pick to another owner.
function selectionKey(entry: PaletteEntry): string {
  if (entry.kind !== 'session' || entry.verified || entry.reference) return paletteEntryKey(entry);
  const { created_at, workspace_path } = entry.session;
  return JSON.stringify([paletteEntryKey(entry), created_at, workspace_path]);
}

const optionDomId = (key: string) => `palette-option-${encodeURIComponent(key)}`;

function optionVisible(entry: PaletteEntry, selected = false): boolean {
  return optionInView(document.getElementById(optionDomId(paletteEntryKey(entry))), selected);
}

const MODES: Record<PaletteMode, { title: string; hint: string; empty: string }> = {
  workers: { title: 'Browse workers', hint: 'Find a worker by title or ID',
    empty: 'Try a title, a parent chat, or the start of a session ID.' },
  closed: { title: 'Recently closed tabs', hint: 'Search recently closed tabs and recent chats',
    empty: 'Try another chat title or project name.' },
  all: { title: 'Command palette', hint: 'Search commands, files and sessions', empty: 'Try a command, file or session title.' },
  sessions: { title: 'Sessions', hint: 'Find a session by title, project or ID', empty: 'Try another chat title, project or ID.' },
  quick: { title: 'Quick switcher', hint: 'Search projects, sessions and files', empty: 'Try a folder, session title or workspace file.' },
  commands: { title: 'Commands', hint: 'Search commands', empty: 'Try a different action.' },
  projects: { title: 'Projects', hint: 'Search project names and folders', empty: 'Try another project name or folder.' },
  archived: { title: 'Archived sessions', hint: 'Choose a session to restore and open', empty: 'Only archived sessions are shown here.' },
};

function paletteFilePath(workspace: string | undefined, query: string, commands: readonly PaletteCommand[]) {
  const text = query.trim();
  if (/^\/[^\\/]*$/.test(text) && (workspace !== '/' ||
      commands.some(c => c.keywords.some(word => word.toLowerCase().startsWith(text.toLowerCase()))))) return;
  if (/^[a-z][a-z+.\d-]+:\/\//i.test(text) && !/^file:/i.test(text)) return;
  return fullFileQuery(workspace, query);
}

function fileSearchError(reason: unknown): string {
  if (typeof reason === 'string' && reason.trim().length > 0) return reason.trim();
  if (reason instanceof Error && reason.message.trim().length > 0) return reason.message.trim();
  return 'Could not search workspace files.';
}

export function CommandPalette({
  workers,
  workerBlocked,
  onOpenWorker,
  closedSearch,
  onOpenHistory,
  watchTick = 0,
  onOpenSetting,
  settingsBlocked,
  showLanguageServers,
  recentFiles,
  mode = 'all',
  projects,
  projectBlocked,
  archived,
  onOpenProject,
  checkouts,
  inventory,
  onPickProjectChat,
  onBrowseSessions,
  onPickArchived,
  onUnarchive,
  archiveBlocked,
  onRefreshProjects,
  commands,
  pickerKeymap,
  fileShortcutOwner,
  sessions,
  pinnedIds = [],
  onDismiss,
  onCommand,
  onOpenSession,
  onOpenFile,
  searchFiles,
  workspacePath,
  restoreMessage,
  onOpenMessage,
}: {
  restoreMessage?: SearchTarget;
  onOpenMessage?: (target: SearchTarget, source: HomeOverview) => void;
  onOpenWorker?: (choice: WorkerChoice) => void;
  onOpenSetting?: (setting: SettingHit) => void;
  onOpenHistory?: (hit: ClosedHit, query: string) => void;
  onOpenProject?: (path: string) => void;
  checkouts?: PaletteCheckouts;
  inventory?: PaletteInventory;
  onPickProjectChat?: (row: HomeSession, source: HomeOverview) => void;
  onBrowseSessions?: (path: string | null, source: HomeOverview) => void;
  onPickArchived?: (row: HomeSession, source: HomeOverview) => void;
  onUnarchive?: (row: HomeSession, source: HomeOverview, current: () => boolean) => Promise<boolean>;
  archiveBlocked?: string;
  onRefreshProjects?: () => void;
  /**
   * T105: bumped by App (debounced) when the workspace filesystem changes
   * while the palette is open; a non-empty query re-runs the Files search.
   */
  watchTick?: number;
  workspacePath?: string;
  commands: readonly PaletteCommand[];
  pickerKeymap?: EffectiveKeymap;
  /** Only the workbench palette may transfer its focus anchor to Quick Open. */
  fileShortcutOwner?: () => string | null;
  sessions: readonly HomeSession[];
  /** Pinned session ids (T20): pinned recent sessions sort first. */
  pinnedIds?: readonly string[];
  /** Escape / click-away / close button: App restores the previous focus. */
  onDismiss: () => void;
  onCommand: (id: PaletteCommandId, fileQuery?: string) => void;
  onOpenSession: (sessionId: string) => void;
  /** T69: open a workspace-relative file from the Files section in the read-only viewer. */
  onOpenFile: (path: string, line?: number, column?: number, endLine?: number) => void;
  /** T69: workspace file search (injectable for tests); defaults to the Tauri command. */
  searchFiles?: (query: string, limit: number) => Promise<WorkspaceFileMatch[]>;
} & PaletteScope) {
  const returning = mode === 'quick' && restoreMessage?.workspace === workspacePath ? restoreMessage : undefined;
  const [query, changeText] = useState(returning?.query ?? '');
  const origin = inventory?.board.activeSession;
  // Returning to the same chat later does not revive text from its earlier visit.
  const owner = useMemo(() => ({}), [workspacePath, inventory?.board.workspacePath, origin?.id, origin?.created_at]);
  const fileOwner = workspacePath && inventory?.board.workspacePath === workspacePath ? owner : null;
  const [typedBy, setTypedBy] = useState(fileOwner);
  const [activeKey, setActiveKey] = useState<PaletteSelection>(() => returning ? quickMessageKey(returning) : null);
  const pointer = useRef<{ x: number; y: number } | null>(null);
  const [drill, setDrill] = useState<ProjectDrill & {
    project: SidebarProject; source?: HomeOverview; visit: object;
  } | null>(null);
  const [trees, setTrees] = useState<{
    saved: ProjectInput; key: string; path: string; name: string; owner: object; generation: number;
    initial: Promise<CheckoutResult>;
  } | null>(null);
  const [retry, setRetry] = useState(0);
  const [scope, setScope] = useState<QuickScope | null>(null);
  const [archiveVisit, setArchiveVisit] = useState<object | null>(mode === 'archived' ? owner : null);
  const restore = useRef<ProjectInput | null>(null);
  const [selection, setFilter] = useState<{
    project: SidebarProject; source: HomeOverview; owner?: string; createdAt?: number; visit: object;
  } | null>(null);
  const filter = selection?.project ?? null;
  const [pick, setPick] = useState<{ saved: ProjectInput; key: PaletteSelection } | null>(null);
  const [heldRoot, setHeldRoot] = useState<{
    scope: string; text: string; path: string | null; owner: object;
  } | null>(null);
  const [caret, setCaret] = useState<number | null>(null);
  const composing = useRef(false);
  const [composingQuery, setComposingQuery] = useState(false);
  function setComposing(active: boolean) {
    composing.current = active;
    setComposingQuery(active);
  }
  const returnedWithBackspace = useRef(false);
  function setQuery(text: string, position: number | null = null) {
    changeText(text);
    setTypedBy(fileOwner);
    setCaret(position);
    setActiveKey(null);
    if (!pick && scope === 'quick' && !text.trimStart().startsWith('>')) setScope(null);
  }
  const [now] = useState(() => Date.now());
  // T69 Files section: debounced host search, bounded and stale-guarded.
  const [fileResults, setFileResults] = useState<WorkspaceFileMatch[]>([]);
  const [filesLoading, setFilesLoading] = useState(false);
  const [filesError, setFilesError] = useState<string | null>(null);
  const scheduleFiles = useWorkspaceFileSearch();
  const searchFilesRef = useRef(searchFiles);
  searchFilesRef.current = searchFiles;
  const inputRef = useRef<HTMLInputElement>(null);
  const fileButton = useRef<HTMLButtonElement>(null);
  const filePress = useRef<{ search: object; owner: string | null } | null>(null);

  useEffect(() => {
    inputRef.current?.focus();
    inputRef.current?.select();
    const previousOverflow = document.body.style.overflow;
    document.body.style.overflow = 'hidden';
    return () => {
      document.body.style.overflow = previousOverflow;
    };
  }, []);

  const mac = pickerKeymap?.isMac ?? detectMacPlatform();
  const browseShortcut = mac ? '⌥ ↵' : 'Alt ↵';
  const switcher = mode === 'quick' && !drill;
  const prefix = !pick && query.trimStart().startsWith('>');
  const selected: QuickScope = scope ?? (prefix && !drill ? 'commands' : 'quick');
  const commandsOnly = !drill && prefix && (mode === 'all' || (switcher && selected === 'commands'));
  const currentMode = mode === 'quick' ? selected : commandsOnly ? 'commands' : mode;
  const restoreChat = switcher && selected === 'archived';
  const archiveList = restoreChat || mode === 'archived';
  const checkedArchive = restoreChat || (mode === 'archived' && !!inventory);
  const canFilter = switcher && selected !== 'commands' && selected !== 'projects';
  const listProjects = canFilter || !!checkouts || !!drill || currentMode === 'all';
  const choices = useMemo(() => listProjects ? projectChoices(inventory, projects) : [], [listProjects, inventory, projects]);
  const filterProjects = useMemo(() => choices.map(({ project }) => project), [choices]);
  const reserved = canFilter && /(?:^|\s)project:/i.test(query);
  const inline = reserved && !pick ? projectToken(query, caret, text =>
    (heldRoot?.scope === 'filter' && heldRoot.text === text) || projectRoot(text, filterProjects) !== undefined) : null;
  const picker = pick || inline;
  const standardTabs = useMemo(() => defaultScopeKeys(pickerKeymap), [pickerKeymap]);
  const cycleScopes = switcher && !picker && standardTabs;
  const needle = pick ? query : inline?.needle;
  const options = useMemo(() => needle === undefined ? null : projectOptions(choices, needle), [choices, needle]);
  const selectedProject = canFilter && !picker ? filter : null;
  const project = drill ?? selectedProject;
  const ordinary = !project && !picker && (currentMode === 'quick' || currentMode === 'all');
  const recent = usePaletteSessions(ordinary, sessions);
  const verifySelection = !project && !picker && (restoreChat || (switcher && selected === 'sessions'));
  const staleArchive = checkedArchive && (archiveVisit !== owner || (mode === 'archived' && !fileOwner));
  const scoped = useQuickSwitchRows(verifySelection || (checkedArchive && !switcher), archiveList,
    archiveList ? archived : sessions, inventory, projectBlocked ||
    (staleArchive ? 'The chat changed. Reopen Archived sessions.' : archiveList ? archiveBlocked : undefined));

  function chooseScope(next: QuickScope) {
    if (!switcher || composing.current) return;
    const input = inputRef.current;
    if (!input) return;
    const { selectionStart, selectionEnd, selectionDirection } = input;
    setScope(next === 'quick' && !prefix ? null : next);
    setArchiveVisit(next === 'archived' ? owner : null);
    if (pick) {
      finishFilter(pick.saved, null);
      return;
    }
    setActiveKey(null);
    input.focus();
    input.setSelectionRange(selectionStart, selectionEnd, selectionDirection ?? undefined);
    document.getElementById(LISTBOX_ID)?.scrollTo?.(0, 0);
  }
  const canBrowse = !!inventory && !!onPickProjectChat && (currentMode === 'quick' || currentMode === 'projects');
  const blocked = !!project && (!!projectBlocked || (restoreChat && !!archiveBlocked) || (drill
    ? !canBrowse || !projects?.some((item) => item.path === drill.path)
    : !choices.some((item) => item.project.path === project.path && item.project.name === selectedProject?.name)));
  const chats = useProjectChats(inventory, project, blocked, retry, query, pinnedIds,
    selectedProject ? { archived: restoreChat, rows: restoreChat ? archived : sessions } : undefined);
  // The project was chosen by the user. Recheck its exact path, name,
  // inventory and original visit before offering a separate Search view.
  const selectedScope = drill ?? (selectedProject && selection);
  // The standalone command and Quick tab share the same incomplete list.
  // Keep their distinct restore actions and only share the route to Search.
  const partialArchive = useMemo(() => archiveList && !picker && partialArchiveHistory(inventory, selectedProject?.path),
    [archiveList, picker, inventory, selectedProject]);
  const allowBrowse = onBrowseSessions && fileOwner && !blocked && !projectBlocked && !archiveBlocked &&
    !chats.loading && !chats.error && !chats.unavailable && !scoped.status &&
    (archiveList ? partialArchive && archiveVisit === owner : chats.truncated);
  // Only an explicitly chosen, unfiltered Archived list can offer global
  // Search. A stale or missing project never broadens to all projects.
  const browsePath = !allowBrowse ? undefined : !selectedScope ? (partialArchive ? null : undefined) :
    selectedScope.visit === fileOwner && selectedScope.source === inventory?.source &&
    selectedScope.project.path !== workspacePath && !selectedScope.project.isCurrent &&
    choices.some(({ project }) => project.path === selectedScope.project.path && !project.isCurrent &&
      project.name === selectedScope.project.name) ? selectedScope.project.path : undefined;
  const browseHistory = useMemo(() => browsePath !== undefined && inventory?.source
    ? { path: browsePath, source: inventory.source, query, owner, restoreChat } : null,
    [browsePath, inventory?.source, query, owner, restoreChat]);
  const browsePress = useRef<typeof browseHistory>(null);
  const display = picker ? {
    title: 'Filter by project', hint: 'Filter by project name or folder', empty: 'Type a folder path to distinguish projects.',
  } : project ? {
    title: 'Project chats', hint: 'Search by chat title or ID', empty: 'Try another title or ID, or go back to projects.',
  } : MODES[currentMode];
  const globalQuery = !project && !picker && !reserved;
  const includeSettings = globalQuery && !!onOpenSetting && (currentMode === 'all' || currentMode === 'quick');
  const hint = !includeSettings ? display.hint : currentMode === 'quick'
    ? 'Search projects, sessions, files and settings' : 'Search commands, files, sessions and settings';
  const trimmedQuery = commandsOnly ? query.trimStart().slice(1).trim() : query.trim();
  const showQuickActions = globalQuery && switcher && selected === 'quick' && !!trimmedQuery;
  // A bare copied ID is the same direct navigation intent as @session:ID.
  // Keep literal title matches available for an explicit click or arrow
  // selection, without searching files or sending Enter to a namesake.
  const sessionMode = !!project || currentMode === 'all' || currentMode === 'quick' ||
    currentMode === 'sessions' || currentMode === 'archived';
  const requestedId = !picker && (parseSessionMention(trimmedQuery) ||
    (sessionMode && parseSessionReference(trimmedQuery)));
  // Once an absolute path identifies a root, a project refresh must not
  // redirect Enter to a prefix, a case variant or a chat bearing its name.
  const rootScope = picker ? 'filter' : globalQuery && (currentMode === 'quick' || currentMode === 'projects')
    ? currentMode : null;
  const rootText = needle ?? trimmedQuery;
  const currentRoot = useMemo(() => rootScope === null ? undefined :
    projectRoot(rootText, rootScope === 'filter' ? filterProjects : projects ?? []),
    [rootScope, rootText, filterProjects, projects]);
  const retained = heldRoot?.scope === rootScope && heldRoot.text === rootText ? heldRoot : null;
  const requestedRoot = retained && retained.owner !== owner ? null : retained ? retained.path : currentRoot;
  useLayoutEffect(() => {
    if (retained) return;
    if (rootScope && currentRoot !== undefined) {
      setHeldRoot({ scope: rootScope, text: rootText, path: currentRoot, owner });
    } else if (heldRoot) setHeldRoot(null);
  }, [rootScope, rootText, currentRoot, owner, heldRoot, retained]);
  const fileText = globalQuery && !requestedId && requestedRoot === undefined &&
    (currentMode === 'all' || currentMode === 'quick') ? query : '';
  // A copied path is distinct from a slash command or ordinary search
  // text. Do not send it to body search or activate a same-named chat.
  const full = useMemo(() => paletteFilePath(workspacePath, fileText, commands), [workspacePath, fileText, commands]);
  const directFile = full !== undefined;
  const fileTarget = full ?? fileQueryTarget(directFile ? '' : fileText);
  const positionText = full?.literal ?? trimmedQuery;
  const fileQuery = trees || (directFile && (!fileOwner || typedBy !== fileOwner)) ? '' : fileTarget.query;
  const messages = useQuickMessages(
    !trees && showQuickActions && onOpenMessage && !projectBlocked && !prefix && !composingQuery &&
      !trimmedQuery.startsWith('@') && !requestedId && requestedRoot === undefined && !directFile && fileTarget.line === undefined
      ? trimmedQuery : '',
    workspacePath, inventory, pinnedIds,
  );

  // T69: ask the host only when there is a query; debounce typing and ignore
  // responses that arrive after the query changed or the dialog closed.
  useLayoutEffect(() => {
    // A file watch refresh can remove the focused expansion button even
    // when the query is unchanged. Do not return focus after an intentional move.
    filePress.current = null;
    const button = fileButton.current;
    if (button && document.activeElement === button && fileOwnerKey()) {
      pickerAnchor(undefined, button)?.focus({ preventScroll: true });
    }
    setFileResults([]);
    setFilesError(null);
    if (fileQuery.length === 0) {
      setFilesLoading(false);
      return;
    }
    setFilesLoading(true);
    return scheduleFiles({
      workspace: workspacePath, query: fileQuery, limit: PALETTE_FILE_LIMIT,
      delay: PALETTE_FILE_DEBOUNCE_MS, lookup: searchFilesRef.current,
      result(rows) {
        if (directFile && !validFileResults(rows, PALETTE_FILE_LIMIT)) {
          setFilesError('The file list could not be verified.');
        } else setFileResults(boundPaletteFiles(Array.isArray(rows) ? rows : []));
        setFilesLoading(false);
      },
      error(reason) {
        setFileResults([]);
        setFilesLoading(false);
        setFilesError(directFile ? 'Could not verify this workspace file.' : fileSearchError(reason));
      },
    });
  }, [fileQuery, directFile, watchTick, currentMode, workspacePath, scheduleFiles]);

  const results = useMemo(
    () => options ?? chats.results ??
      paletteResults(
        commands,
        verifySelection ? scoped.filtered : recent.rows,
        trimmedQuery,
        pinnedIds,
        !fileQuery ? [] : full ? exactFileRows(full, fileResults) : fileResults,
        { mode: currentMode, directFile, projects, projectBlocked, archived: checkedArchive ? scoped.filtered : archived,
          recentFiles, closedSearch, workers, workerBlocked, includeSettings, settingsBlocked, showLanguageServers, inventory, verifySelection, showQuickActions },
      ),
    [options, chats.results, commands, recent.rows, pinnedIds, trimmedQuery, fileQuery, full, directFile, fileResults, currentMode, projects, projectBlocked,
      archived, recentFiles, closedSearch, workers, workerBlocked, includeSettings, settingsBlocked, showLanguageServers, inventory,
      verifySelection, scoped.filtered, checkedArchive, showQuickActions],
  );
  // Keep every existing row in place as message results arrive. A return
  // restores just the query and exact key and always requests fresh hits.
  // Only a deliberately selected project in Sessions offers the existing
  // new-thread route. A filter is not authority to switch workspaces after
  // the originating chat, project list or alias has changed.
  const draftScope = !!selectedProject && selected === 'sessions' && !trimmedQuery;
  const draftProject = draftScope && onOpenProject && !blocked && !chats.loading && !chats.unavailable && !chats.error &&
    inventory && selection && inventory.source === selection.source &&
    selection.owner === inventory.board.activeSession?.id && selection.createdAt === inventory.board.activeSession?.created_at &&
    (workspacePath === undefined || workspacePath === inventory.board.workspacePath) &&
    choices.some(({ project }) => project.path === selectedProject.path && project.isCurrent === selectedProject.isCurrent) &&
    selectedProject.isCurrent === (selectedProject.path === inventory.board.workspacePath)
    ? selectedProject : null;
  // Show the file status below existing choices. Once the user picks a
  // result that files would displace, leave new files there for this search.
  // Keep only the group order. All rows still come from the current results.
  const search = useMemo(() => ({}), [owner, currentMode, query, fileQuery]);
  const [filesLast, setFilesLast] = useState<object | null>(null);
  const waitingForFiles = !!fileQuery && filesLoading;
  const appendFiles = filesLast === search;
  const entries = useMemo<PaletteEntry[]>(() => {
    if (draftProject) return [{ kind: 'draft', project: draftProject }, ...results.entries];
    const rows = !requestedId && messages.rows.length ? [...results.entries, ...messages.rows] : results.entries;
    return appendFiles ? [...rows.filter(row => row.kind !== 'file'), ...rows.filter(row => row.kind === 'file')] : rows;
  }, [results.entries, messages.rows, requestedId, draftProject, appendFiles]);
  const groups: PaletteGroup[] = draftProject ? ['draft', ...results.order] : messages.pending || messages.failed || messages.rows.length
    ? [...results.order, 'message'] : results.order;
  const order: PaletteGroup[] = waitingForFiles || appendFiles
    ? [...groups.filter(group => group !== 'file'), 'file'] : groups;
  const sections = useMemo(() => paletteSectionStarts(entries), [entries]);
  const labels = useMemo(() => quickSessionLabels(entries, choices), [entries, choices]);
  const checkingClosed = currentMode === 'closed' && closedSearch?.checking === true;

  // Default to the first available row only until a deliberate selection.
  // If that row disappears, wait for another pick or an edited query.
  const activeIndex = useMemo(() => {
    if (entries.length === 0 || activeKey === SCROLLED_AWAY) return -1;
    if (activeKey !== null) {
      return entries.findIndex((entry) => isPaletteEntrySelectable(entry) && selectionKey(entry) === activeKey);
    }
    if (requestedRoot !== undefined) {
      if (!requestedRoot || requestedRoot !== currentRoot) return -1;
      return entries.findIndex(entry => (entry.kind === 'project' || entry.kind === 'filter') &&
        entry.project?.path === requestedRoot && isPaletteEntrySelectable(entry));
    }
    if (directFile) return entries.findIndex(entry => entry.kind === 'file');
    if (picker) return entries.length === 1 || !needle?.trim() ? 0 : -1;
    // Choosing a filter never arms Enter to start a draft or open a chat.
    if (draftScope) return -1;
    if (requestedId) {
      // Notes mentioning this token remain clickable and arrow-selectable.
      // Enter on a pasted ID can open only its exact visible chat.
      return entries.findIndex(entry => entry.kind === 'session' && entry.session.id === requestedId && entry.reference);
    }
    // A recent chat must not receive Enter while the most recently
    // closed view is awaiting verification. Explicit selections work.
    // Archived is a manual restore action. Query changes clear the pick.
    if (restoreChat || (checkingClosed && entries[0]?.kind === 'recent')) return -1;
    // Commands appended to All need a deliberate pick. Never let Enter run
    // one while the user is waiting for file results or after a late miss.
    // A revoked action must never arm an adjacent command, even if the
    // search text changes during revocation.
    if (entries[0]?.kind === 'command' && boundCommand(entries[0].command.id) &&
        !isPaletteEntrySelectable(entries[0])) return -1;
    const first = firstSelectableIndex(entries);
    if (entries[first]?.kind === 'message' && filesLoading) return -1;
    return showQuickActions && entries[first]?.kind === 'command' ? -1 : first;
  }, [entries, activeKey, checkingClosed, restoreChat, showQuickActions, filesLoading, requestedId, picker, needle, draftScope,
    requestedRoot, currentRoot, directFile]);
  const activeEntry = activeIndex >= 0 ? entries[activeIndex] : undefined;
  const chooseResult = (!!requestedId || requestedRoot !== undefined || directFile || draftScope || activeKey === SCROLLED_AWAY) &&
    !activeEntry && entries.length > 0;
  const activeOptionId = activeEntry ? optionDomId(paletteEntryKey(activeEntry)) : undefined;

  // Restoring without opening is a separate action. Keep the choice bound
  // to a deliberate pick, its visible position and this exact inventory.
  const archiveBar = restoreChat && !picker && !!onUnarchive;
  const archiveSource = archiveBar && !blocked && !projectBlocked && !archiveBlocked && !scoped.status &&
    !chats.loading && !chats.unavailable && !chats.error && !chats.truncated ? inventory?.source : undefined;
  const generation = useMemo(() => archiveSource ? {} : null,
    [archiveSource, query, project, inventory?.board.activeSession, owner]);
  const [archivePick, setArchivePick] = useState<ArchiveChoice | null>(null);
  const [archivePending, setArchivePending] = useState(false);
  const [archiveFailed, setArchiveFailed] = useState<ArchiveChoice | null>(null);
  const pendingArchive = useRef(false);
  const liveArchive = useRef<ArchiveChoice | null>(null);
  const pressedArchive = useRef<ArchiveChoice | false | null>(null);
  const pressedRestore = useRef<{ entry: PaletteEntry; source?: HomeOverview; query: string } | false | null>(null);
  const archiveButtonPress = useRef<ArchiveChoice | null>(null);
  const choice = archivePick && archivePick.generation === generation && activeIndex === archivePick.index &&
    activeEntry?.kind === 'session' && activeEntry.session === archivePick.row && activeEntry.session.title === archivePick.title &&
    selectionKey(activeEntry) === archivePick.key && inventory && quickArchiveOwner(activeEntry.session, inventory)
    ? archivePick : null;
  useLayoutEffect(() => {
    liveArchive.current = choice;
    if (archivePick && !choice) {
      setArchivePick(null);
      if (activeKey === archivePick.key) setActiveKey(SCROLLED_AWAY);
    }
    if (archiveFailed && archiveFailed !== choice) setArchiveFailed(null);
    return () => { liveArchive.current = null; };
  }, [choice, archivePick, archiveFailed, activeKey]);

  async function unarchive() {
    const input = inputRef.current;
    if (!onUnarchive || !choice || !archiveSource || !activeEntry || !input || pendingArchive.current) return;
    const visible = () => liveArchive.current === choice && !composing.current && input.isConnected &&
      input.value === query && !input.closest('[hidden],[inert],[aria-hidden="true"]') &&
      optionVisible(activeEntry, true);
    const reviewed = () => document.activeElement === input && visible();
    if (!visible()) return;
    input.focus({ preventScroll: true });
    if (!reviewed()) return;
    pendingArchive.current = true;
    setArchivePending(true);
    setArchiveFailed(null);
    let applied = false;
    try {
      applied = (await onUnarchive(choice.row, archiveSource, reviewed)) === true;
    } catch { /* Leave the verified row available for a deliberate retry. */ }
    pendingArchive.current = false;
    setArchivePending(false);
    if (liveArchive.current !== choice) return;
    if (!applied) setArchiveFailed(choice);
    else {
      setArchivePick(null);
      setActiveKey(SCROLLED_AWAY);
    }
  }

  const projectChoice = !drill && canBrowse && activeEntry?.kind === 'project' && !activeEntry.disabledReason
    ? activeEntry : null;
  const checkoutProject = canBrowse && !projectBlocked && checkouts && fileOwner &&
    projects?.filter(row => row.isCurrent).length === 1
    ? choices.find(row => row.project.isCurrent && row.project.path === workspacePath)?.project : undefined;
  const worktreesAction = !!checkoutProject && projectChoice?.project.path === checkoutProject.path;
  const worktreesShortcut = mac ? 'Meta+Enter' : 'Control+Enter';

  function viewWorktrees(entry: Extract<PaletteEntry, { kind: 'project' }>) {
    const input = inputRef.current;
    if (!input?.isConnected || input.value !== query || composing.current || !checkoutProject || !checkouts ||
        !entries.includes(entry) || entry.disabledReason || entry.project.path !== checkoutProject.path ||
        !entry.project.isCurrent || !optionVisible(entry)) return;
    const { path, name } = checkoutProject;
    const key = selectionKey(entry);
    setActiveKey(key);
    setTrees({ saved: projectInput(input), key, path, name, owner, generation: checkouts.owner,
      initial: paletteWorktrees(path, checkouts.list) });
  }
  // Keep the selected chat's identity even if a refresh removes it. Never
  // transfer Enter to the next row until a fresh selection or query.
  useLayoutEffect(() => {
    if (typeof activeKey === 'string' && activeKey.startsWith('draft:') && !draftProject) setActiveKey(null);
    if (!activeKey && activeEntry && (project || (activeEntry.kind === 'filter' && requestedRoot === undefined) ||
        (activeEntry.kind === 'command' && boundCommand(activeEntry.command.id)) ||
        (directFile && activeEntry.kind === 'file') ||
        activeEntry.kind === 'message' ||
        (activeEntry.kind === 'session' && (ordinary || activeEntry.reference || activeEntry.verified)))) {
      setActiveKey(selectionKey(activeEntry));
    }
    const origin = restore.current;
    if (drill || !origin) return;
    restore.current = null;
    inputRef.current?.focus();
    inputRef.current?.setSelectionRange(origin.start, origin.end, origin.direction);
  }, [activeEntry, activeKey, drill, trees, project, query, pick, draftProject, requestedRoot, directFile, ordinary]);

  function browse(entry: Extract<PaletteEntry, { kind: 'project' }>) {
    const input = inputRef.current;
    if (!input || !canBrowse || drill || entry.disabledReason || composing.current) return;
    setDrill({
      path: entry.project.path, query, key: paletteEntryKey(entry),
      project: entry.project, source: inventory?.source, visit: owner,
      start: input.selectionStart ?? 0, end: input.selectionEnd ?? 0, direction: input.selectionDirection ?? 'none',
    });
    setQuery('');
    input.focus();
  }

  function goBack() {
    if (!drill) return;
    restore.current = drill;
    changeText(drill.query);
    setActiveKey(drill.key);
    setDrill(null);
  }

  function openFilter() {
    const input = inputRef.current;
    if (!canFilter || !input || pick || composing.current || input.value !== query) return;
    const key = activeKey ?? (activeEntry && selectionKey(activeEntry)) ?? null;
    setPick({ saved: inline?.saved ?? projectInput(input), key: inline ? null : key });
    setQuery(inline?.needle ?? '');
    input.focus();
  }

  function finishFilter(saved: ProjectInput, key: PaletteSelection) {
    setPick(null);
    restore.current = saved;
    changeText(saved.query);
    setCaret(saved.start === saved.end ? saved.start : null);
    setActiveKey(key);
    document.getElementById(LISTBOX_ID)?.scrollTo?.(0, 0);
  }

  function escape() {
    if (picker) finishFilter(picker.saved, pick?.key ?? null);
    else if (drill) goBack();
    else onDismiss();
  }

  // Browse and Back are real controls. Tab moves focus around the dialog,
  // including the clear / retry actions, with Escape available from each.
  function panelKey(event: ReactKeyboardEvent<HTMLDivElement>) {
    if (event.defaultPrevented || !cycleControls || composing.current || event.nativeEvent.isComposing ||
        event.keyCode === 229) return;
    if (cycleScopes && event.key === 'Tab' && event.ctrlKey && !event.metaKey && !event.altKey &&
        !event.getModifierState('AltGraph')) {
      const tab = event.target instanceof HTMLButtonElement && event.target.matches('.quick-switch-tabs [role=tab]')
        ? event.target : undefined;
      if (!tab && event.target !== inputRef.current) return;
      event.preventDefault();
      event.stopPropagation();
      if (event.repeat || event.target !== document.activeElement || !pickerAnchor(undefined, tab)) return;
      const next = stepScope(selected, event.shiftKey);
      if (next) chooseScope(next);
      return;
    }
    if (canFilter && (pickerKeymap ? resolveKeymapAction(event, pickerKeymap) === 'openProject'
      : chordFromEvent(event, mac) === 'Mod+O')) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) openFilter();
      return;
    }
    if (event.metaKey || event.ctrlKey || event.altKey) return;
    if (event.key === 'Escape' && !event.shiftKey) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) escape();
    } else if (event.key === 'Tab') {
      event.preventDefault();
      // Treat the tablist as one stop, even while an unselected tab has focus.
      const onTab = document.activeElement?.closest('.quick-switch-tabs');
      const controls = [...event.currentTarget.querySelectorAll<HTMLElement>('button:enabled, input:enabled')]
        .filter((control) => onTab?.contains(control) ? document.activeElement === control : control.tabIndex >= 0);
      const i = controls.indexOf(document.activeElement as HTMLElement);
      controls[(i + controls.length + (event.shiftKey ? -1 : 1)) % controls.length]?.focus();
    }
  }

  useLayoutEffect(() => {
    if (!activeOptionId || trees) return;
    document.getElementById(activeOptionId)?.scrollIntoView({ block: 'nearest' });
  }, [activeOptionId, trees]);

  function mayMove(entry: PaletteEntry) {
    return waitingForFiles && (entry.kind === 'message' || (currentMode === 'all' && entry.kind === 'session'));
  }

  function highlight(entry: PaletteEntry) {
    if (mayMove(entry)) setFilesLast(search);
    setActiveKey(selectionKey(entry));
  }

  function activate(index: number) {
    const entry = entries[index];
    if (entry && isPaletteEntrySelectable(entry)) {
      highlight(entry);
      if (generation && inventory && entry.kind === 'session' && (entry.verified || entry.scoped) &&
          quickArchiveOwner(entry.session, inventory)) {
        const pick = { generation, index, row: entry.session, key: selectionKey(entry), title: entry.session.title };
        setArchivePick(pick);
        return pick;
      }
    }
  }

  function step(direction: 1 | -1) {
    if (activeKey === SCROLLED_AWAY || (activeEntry && !optionVisible(activeEntry, true)) ||
        (!activeEntry && document.getElementById(LISTBOX_ID)?.scrollTop)) {
      // Re-enter at the near edge of the visible range. Skip disabled
      // actions just as in ordinary keyboard navigation.
      const start = direction === 1 ? 0 : entries.length - 1;
      for (let i = start; i >= 0 && i < entries.length; i += direction) {
        if (isPaletteEntrySelectable(entries[i]) && optionVisible(entries[i])) return activate(i);
      }
    }
    activate(movePaletteIndex(entries, activeIndex, direction));
  }

  function execute(entry: PaletteEntry | undefined) {
    if (composing.current || !entry || inputRef.current?.value !== query || !isPaletteEntrySelectable(entry)) return;
    if (restoreChat && pendingArchive.current) return;
    if (checkedArchive && entry.kind === 'session' && (staleArchive || scoped.status || projectBlocked || archiveBlocked ||
        !inventory?.source || !entries.includes(entry) || !inputRef.current?.isConnected || document.hidden ||
        inputRef.current.closest('[hidden],[inert],[aria-hidden="true"]') || !optionVisible(entry))) return;
    if (entry.kind === 'filter') {
      if (!picker || !entries.includes(entry)) return;
      setFilter(entry.project && inventory?.source ? {
        project: entry.project, source: inventory.source, visit: owner,
        owner: inventory.board.activeSession?.id, createdAt: inventory.board.activeSession?.created_at,
      } : null);
      finishFilter(picker.saved, null);
      return;
    }
    if (entry.kind === 'draft') {
      const field = inputRef.current;
      if (entry.project === draftProject && entries.includes(entry) && field?.isConnected &&
          !field.closest('[hidden],[inert],[aria-hidden="true"]') && optionVisible(entry)) {
        onOpenProject?.(entry.project.path);
      }
      return;
    }
    if (project) {
      if (entry.kind === 'session' && entry.scoped && inventory?.source && !blocked && entries.includes(entry)) {
        if (restoreChat) onPickArchived?.(entry.session, inventory.source);
        else onPickProjectChat?.(entry.session, inventory.source);
      }
      return;
    }
    if (entry.kind === 'command') {
      if ((entry.command.id === 'toggle-compaction' || entry.command.id === 'reload-workspace' || entry.command.id === 'open-home') &&
          (!entries.includes(entry) || !inputRef.current?.isConnected || !optionVisible(entry))) return;
      onCommand(entry.command.id);
    } else if (entry.kind === 'worker') {
      onOpenWorker?.(entry.choice);
    } else if (entry.kind === 'message') {
      const input = inputRef.current;
      if (inventory?.source && input?.isConnected && input.value.trim() === entry.target.query && messages.current(entry)) {
        onOpenMessage?.(entry.target, inventory.source);
      }
    } else if (entry.kind === 'closed' || entry.kind === 'recent') {
      onOpenHistory?.(entry.hit, trimmedQuery);
    } else if (entry.kind === 'setting') {
      onOpenSetting?.(entry.setting);
    } else if (entry.kind === 'project') {
      onOpenProject?.(entry.project.path);
    } else if (entry.kind === 'file') {
      if (directFile && (!fileQuery || filesLoading || filesError || !entries.includes(entry) ||
          !inputRef.current?.isConnected || inputRef.current.closest('[hidden],[inert],[aria-hidden="true"]') ||
          document.hidden || !optionVisible(entry))) return;
      const position = fileQueryPosition(positionText, fileTarget, entry.file);
      if (!position) onOpenFile(entry.file.path);
      else if (position.endLine !== undefined) onOpenFile(entry.file.path, position.line, undefined, position.endLine);
      else if (position.column === undefined) onOpenFile(entry.file.path, position.line);
      else onOpenFile(entry.file.path, position.line, position.column);
    } else if (entry.verified) {
      if (!inventory?.source || !entries.includes(entry) || !verifySelection || scoped.status) return;
      if (restoreChat) onPickArchived?.(entry.session, inventory.source);
      else onPickProjectChat?.(entry.session, inventory.source);
    } else if (entry.reference && inventory) {
      if (inventory.source && entries.includes(entry)) onPickProjectChat?.(entry.session, inventory.source);
    } else {
      if (!entries.includes(entry) || !recent.current(entry.session)) {
        setActiveKey(SCROLLED_AWAY);
        return;
      }
      onOpenSession(entry.session.id);
    }
  }

  const projectRootActions = currentMode === 'projects' && globalQuery && !trees;
  const addFolder = projectRootActions && !projectBlocked && pickerKeymap &&
    commands.some(command => command.id === 'open-folder' && !command.disabled)
    ? projectFolderShortcut(pickerKeymap) : undefined;
  const homeShortcut = projectRootActions && !projectBlocked &&
    (!pickerKeymap || projectHomeShortcutAvailable(pickerKeymap)) &&
    entries.some(row => row.kind === 'command' && row.command.id === 'open-home' && !row.command.disabled);

  // This is the same Open file command as a row activation. A nested
  // project picker, local command menu or history scope keeps its own keys.
  const fileRoute = pickerKeymap && fileShortcutOwner && globalQuery && !trees &&
    (ordinary || currentMode === 'commands') && commands.some(row => row.id === 'open-file' && !row.disabled);
  const fileKeys = useMemo(() => {
    const map = pickerKeymap ?? effectiveKeymap({}, false);
    const entries = Object.entries(map.byChord).filter(([, action]) => action === 'quickOpen');
    return { ...map, byChord: Object.fromEntries(entries) };
  }, [pickerKeymap]);

  // The mixed palette intentionally stops at eight rows. Only a deliberate
  // action carries this query to Quick Open. Its normal shortcut starts fresh.
  const moreFiles = !!(fileRoute && ordinary && fileOwner && typedBy === fileOwner && fileQuery && !filesLoading &&
    (filesError || (fileResults.length === PALETTE_FILE_LIMIT && validFileResults(fileResults, PALETTE_FILE_LIMIT))) &&
    !directFile && !/^(?:@|>|[\\/])|(?:^|\s)project:/i.test(trimmedQuery) &&
    fullFileQuery(workspacePath, query) === undefined);
  const cycleControls = canBrowse || !!drill || switcher || !!browseHistory || moreFiles;

  function pickerAnchor(event?: KeyboardEvent, button?: HTMLButtonElement) {
    const field = inputRef.current;
    const panel = field?.closest('.palette-panel');
    if (!field || !panel || !field.isConnected || field.value !== query ||
        button?.closest('[hidden],[inert],[aria-hidden="true"],:disabled') ||
        (field !== document.activeElement && (!button || button !== document.activeElement || !panel.contains(button))) ||
        (event && event.target !== field) || !document.hasFocus() || document.hidden || composing.current ||
        field.closest('[inert],[hidden],[aria-hidden="true"],:disabled,[readonly]') || getContextMenuRequest()) return null;
    return [...document.querySelectorAll(blockedOverlay + ',dialog[open]')].some(node =>
      node !== panel && !node.closest('[inert],[hidden],[aria-hidden="true"]')) ? null : field;
  }

  function fileOwnerKey() {
    const live = fileRoute && fileShortcutOwner?.();
    return live ? JSON.stringify([live, workspacePath, mode, currentMode, watchTick, query]) : null;
  }

  const fileSequence = useShortcutSequence(fileKeys, fileOwnerKey, (event, action) => {
    if (!event.repeat && action === 'quickOpen') onCommand('open-file');
  }, pickerAnchor);

  function handleInputKeydown(event: ReactKeyboardEvent<HTMLInputElement>) {
    if (event.defaultPrevented) return;
    if (composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
      event.stopPropagation();
      return;
    }
    if (fileRoute && pickerKeymap && !event.getModifierState('AltGraph') &&
        !/^(Dead|Process|Unidentified|Compose|AltGraph)$/.test(event.key) && !producesLayoutText(event, mac)) {
      if (resolveKeymapAction(event, pickerKeymap) === 'quickOpen' && pickerAnchor(event.nativeEvent) && fileOwnerKey()) {
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) onCommand('open-file');
        return;
      }
      if (fileSequence.begin(event.nativeEvent, fileKeys)) {
        event.stopPropagation();
        return;
      }
    }
    if (switcher && !picker && (event.key === 'ArrowLeft' || event.key === 'ArrowRight')) {
      if (event.metaKey || event.ctrlKey || event.shiftKey || event.altKey || event.getModifierState('AltGraph')) return;
      const input = event.currentTarget;
      const next = edgeScope(selected, event.key, input, getComputedStyle(input).direction === 'rtl', event.repeat);
      if (next) {
        event.preventDefault();
        chooseScope(next);
      }
      return;
    }
    const altGraph = event.getModifierState('AltGraph');
    if (!altGraph && projectRootActions && pickerKeymap && resolveKeymapAction(event, pickerKeymap) === 'openProject') {
      event.preventDefault();
      event.stopPropagation();
      const field = event.currentTarget;
      if (addFolder && !event.repeat && event.key !== 'Dead' && event.key !== 'Process' &&
          !document.hidden && document.activeElement === field && field.value === query &&
          !field.closest('[hidden],[inert],[aria-hidden="true"]')) onCommand('open-folder');
      return;
    }
    if (!altGraph && homeShortcut && document.activeElement === event.currentTarget &&
        event.key !== 'Dead' && event.key !== 'Process' && chordFromEvent(event, mac) === PROJECT_HOME_CHORD) {
      event.preventDefault();
      event.stopPropagation();
      if (!event.repeat) onCommand('open-home');
      return;
    }
    const move = !altGraph && (!event.ctrlKey || entries.length > 0) &&
      paletteMove(event, mac, pickerKeymap, inputRef.current);
    if (move) {
      event.preventDefault();
      event.stopPropagation();
      switch (move) {
        case 'next': return step(1);
        case 'previous': return step(-1);
        case 'first': return activate(firstSelectableIndex(entries));
        case 'last': return activate(movePaletteIndex(entries, -1, -1));
        case 'next-section': return activate(movePaletteSection(sections, activeIndex, 1));
        case 'previous-section': return activate(movePaletteSection(sections, activeIndex, -1));
      }
    }
    const modified = event.metaKey || event.ctrlKey || event.shiftKey || altGraph;
    switch (event.key) {
      case 'Backspace': {
        // Holding Backspace while deleting text must not back out, and keeping
        // it held after going back must not erase the restored project query.
        if (event.repeat && returnedWithBackspace.current) {
          event.preventDefault();
          return;
        }
        returnedWithBackspace.current = false;
        if (modified || event.altKey || !project || query.length > 0) return;
        event.preventDefault();
        if (!event.repeat) {
          returnedWithBackspace.current = true;
          if (drill) goBack();
          else {
            setFilter(null);
            setActiveKey(null);
          }
        }
        return;
      }
      case 'Enter': {
        event.preventDefault();
        if (archiveBar && event.shiftKey) {
          event.stopPropagation();
          if (!event.repeat && !event.ctrlKey && !event.metaKey && !event.altKey && !altGraph &&
              document.activeElement === inputRef.current) void unarchive();
          return;
        }
        if (worktreesAction && projectChoice && !event.repeat && !event.shiftKey && !event.altKey && !altGraph &&
            (mac ? event.metaKey && !event.ctrlKey : event.ctrlKey && !event.metaKey)) {
          event.stopPropagation();
          if (optionVisible(projectChoice, true)) viewWorktrees(projectChoice);
          return;
        }
        if (event.repeat || modified || !activeEntry || inputRef.current?.value !== query) return;
        // The scroll event may still be pending when Enter arrives.
        if (!optionVisible(activeEntry, true)) {
          setActiveKey(SCROLLED_AWAY);
          return;
        }
        if (activeEntry?.kind === 'draft' && document.activeElement !== inputRef.current) return;
        if (!event.altKey) execute(activeEntry);
        else if (projectChoice) browse(projectChoice);
        return;
      }
      case 'Escape': {
        if (modified || event.altKey) return;
        event.preventDefault();
        event.stopPropagation();
        if (!event.repeat) escape();
        return;
      }
      case 'Tab': {
        if (cycleControls) return;
        // Other palette modes keep their existing input-only focus.
        event.preventDefault();
        inputRef.current?.focus();
        return;
      }
      default:
        return;
    }
  }

  const filtered = query.trim().length > 0;
  const filterShortcut = !pickerKeymap || pickerKeymap.byChord['Mod+O'] === 'openProject'
    ? (mac ? 'Meta+O' : 'Control+O') : null;
  // While the first file search is in flight an empty command/session list is
  // not "no matches" yet — the subtle Files loading row is shown instead.
  const nothing = entries.length === 0 && !checkingClosed && !(fileQuery && filesLoading) &&
    !messages.pending && !messages.failed;
  const headings: Record<PaletteGroup, string> = {
    filter: 'Filter by project',
    draft: 'Project',
    message: 'Messages in this project',
    worker: 'Chat and workers',
    closed: 'Recently closed',
    recent: 'Recent chats',
    setting: 'Settings',
    command: showQuickActions ? 'Actions · choose to run' :
      currentMode === 'quick' || currentMode === 'projects' ? 'Actions' : 'Commands',
    project: currentMode === 'projects' || trimmedQuery ? 'Projects' : 'Recent projects',
    file: fileQuery ? 'Files' : 'Recent files',
    session: chats.localSearch ? (chats.limited ? 'First 200 matches' : 'Matching chats')
      : project && !restoreChat ? (chats.truncated ? 'Most recent 200 chats' : 'Recent chats')
      : restoreChat ? 'Choose a session to restore and open' : currentMode === 'archived' ? 'Archived sessions' : 'Recent sessions',
  };

  function renderRow(entry: PaletteEntry) {
    const key = paletteEntryKey(entry);
    const optionId = optionDomId(key);
    const active = activeOptionId === optionId;
    const disabled = !isPaletteEntrySelectable(entry);
    const common = {
      id: optionId,
      role: 'option',
      'aria-selected': active,
      'aria-disabled': disabled || undefined,
      className: `palette-row palette-${entry.kind}-row${active ? ' is-active' : ''}${disabled ? ' is-disabled' : ''}`,
      onMouseMove: ({ clientX: x, clientY: y }: React.MouseEvent) => {
        // WebKit can emit mousemove on the row scrolling under a still pointer.
        if (pointer.current?.x === x && pointer.current.y === y) return;
        pointer.current = { x, y };
        if (!disabled && (!restoreChat || picker) && !requestedId && !draftScope && !(showQuickActions && entry.kind === 'command')) highlight(entry);
      },
      onPointerDownCapture: (event: React.PointerEvent) => {
        if (mayMove(entry) && !disabled && !event.button && !event.ctrlKey && !event.metaKey && !event.altKey &&
            !event.shiftKey && !composing.current && optionVisible(entry)) highlight(entry);
      },
      onClick: () => execute(entry),
    };
    if (entry.kind === 'draft') {
      const { path, name } = entry.project;
      return (
        <div key={key} {...common} title={'New session in ' + path} aria-label={'New session in ' + path}
          onMouseDown={event => event.preventDefault()}
          onClick={event => {
            if (!event.defaultPrevented && event.button === 0 && event.detail <= 1 && !event.shiftKey &&
                !event.altKey && !event.ctrlKey && !event.metaKey) execute(entry);
          }}>
          <span className="palette-row-icon" aria-hidden="true"><Plus size={15} strokeWidth={1.7} /></span>
          <span className="palette-row-label">New session</span>
          <span className="palette-row-meta">{name}</span>
        </div>
      );
    }
    if (entry.kind === 'filter') {
      const { project: choice } = entry;
      const current = filter?.path === choice?.path;
      return (
        <div key={key} {...common} title={choice?.path} data-path={choice?.path} aria-current={current || undefined}>
          <span className="palette-row-icon" aria-hidden="true">
            {choice ? <ProjectIcon path={choice.path} size={15} /> : <FolderSearch size={15} />}
          </span>
          <span className="palette-row-label">{choice?.name ?? 'All projects'}</span>
          {choice && <span className="palette-row-description">{choice.path}</span>}
          {current && <Check size={14} aria-hidden="true" />}
        </div>
      );
    }
    if (entry.kind === 'command') {
      const { command } = entry;
      const Icon = COMMAND_ICONS[command.id];
      const shortcut = command.id === 'open-folder' ? addFolder?.label : command.shortcut;
      return (
        <div
          key={key}
          {...common}
          aria-label={command.label}
          aria-description={disabled ? command.disabledReason : command.description}
          title={disabled ? `${command.description} — ${command.disabledReason}` : command.description}
        >
          <span className="palette-row-icon" aria-hidden="true"><Icon size={15} strokeWidth={1.7} /></span>
          <span className="palette-row-label">{command.label}</span>
          <span className="palette-row-description">{command.description}</span>
          {disabled ? (
            <span className="palette-row-reason">{command.disabledReason}</span>
          ) : shortcut ? (
            <kbd className="palette-row-shortcut">{shortcut}</kbd>
          ) : null}
        </div>
      );
    }
    if (entry.kind === 'project') {
      const { project } = entry;
      return (
        <div key={key} {...common} title={entry.disabledReason ?? project.path} data-path={project.path}
          aria-description={canBrowse && !disabled ? 'Enter for a new thread. Alt Enter to browse chats.' +
            (checkoutProject?.path === project.path ? ' ' + worktreesShortcut + ' for worktrees.' : '') : undefined}>
          <span className="palette-row-icon" aria-hidden="true"><ProjectIcon path={project.path} size={15} /></span>
          <span className="palette-row-label">{project.name}</span>
          <span className="palette-row-description">{project.path}</span>
          {disabled ? (
            <span className="palette-row-reason">{entry.disabledReason}</span>
          ) : project.isCurrent ? (
            <span className="palette-row-meta">Current</span>
          ) : null}
          {checkoutProject?.path === project.path && !disabled && (
            <span className="palette-project-drill" aria-hidden="true" title={`Browse worktrees in ${project.path}`}
              onMouseDown={event => event.preventDefault()}
              onClick={event => {
                event.stopPropagation();
                if (!event.button && event.detail <= 1 && !event.ctrlKey && !event.altKey && !event.shiftKey &&
                    !event.metaKey) viewWorktrees(entry);
              }}>
              <GitBranch size={15} />
            </span>
          )}
          {canBrowse && !disabled && (
            <span className="palette-project-drill" aria-hidden="true" title={`Browse chats in ${project.path}`}
              onMouseDown={(event) => event.preventDefault()}
              onClick={(event) => { event.stopPropagation(); browse(entry); }}>
              <ChevronRight size={15} />
            </span>
          )}
        </div>
      );
    }
    if (entry.kind === 'file') {
      const { file } = entry;
      const position = fileQueryPosition(positionText, fileTarget, file);
      return (
        <div key={key} {...common} aria-label={file.path} aria-description={position?.label} data-path={file.path} title={file.path}>
          <span className="palette-row-icon" aria-hidden="true"><FileText size={15} strokeWidth={1.7} /></span>
          <span className="palette-row-label">{file.name}</span>
          <span className="palette-row-meta palette-file-dir">{file.dir || './'}</span>
          {position && <span className="palette-row-meta palette-file-point">{position.label}</span>}
        </div>
      );
    }
    if (entry.kind === 'message') {
      const tag = labels.get(entry)?.id;
      const title = <span className="palette-row-label" dir="auto">{entry.title}</span>;
      return (
        <div key={key} {...common}
          aria-label={tag ? `${entry.title} ${tag} — ${entry.parts.map(part => part.text).join('')}` : undefined}
          onClick={(event) => {
            if (!event.button && !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey) execute(entry);
          }}>
          <span className="palette-row-icon" aria-hidden="true"><MessageSquare size={15} /></span>
          <span className="palette-message-body">
            {tag ? (
              <span className="palette-message-title">
                {title}
                <bdi className="palette-session-id" dir="ltr">{tag}</bdi>
              </span>
            ) : title}
            <span className="palette-message-excerpt" dir="auto">
              {entry.parts.map((part, i) => part.match ? <mark key={i}>{part.text}</mark> : part.text)}
            </span>
          </span>
        </div>
      );
    }
    if (entry.kind === 'setting') {
      const { label, group } = entry.setting;
      return (
        <div key={key} {...common} aria-label={label} aria-description={entry.disabledReason ?? group}
          title={entry.disabledReason ?? (group === label ? label : group + ' · ' + label)}>
          <span className="palette-row-icon" aria-hidden="true"><SettingsIcon size={15} strokeWidth={1.7} /></span>
          <span className="palette-row-label">{label}</span>
          {disabled ? <span className="palette-row-reason">{entry.disabledReason}</span>
            : group !== label && <span className="palette-row-meta">{group}</span>}
        </div>
      );
    }
    if (entry.kind === 'worker') {
      const { title, parentTitle, running, depth } = entry.choice;
      const description = [depth ? 'Worker of ' + parentTitle : 'Root chat', running && 'Running', entry.disabledReason]
        .filter(Boolean).join(' · ');
      const Icon = depth ? GitBranch : MessageSquare;
      return (
        <div key={key} {...common} data-worker-depth={depth} aria-label={title} aria-description={description}
          title={title + ' — ' + description}>
          <span className="palette-row-icon" aria-hidden="true"><Icon size={15} strokeWidth={1.7} /></span>
          <span className="palette-row-label">{title}</span>
          {running && <span className="palette-worker-live">Running</span>}
          <span className="palette-row-meta">{entry.disabledReason || parentTitle || 'Root chat'}</span>
        </div>
      );
    }
    if (entry.kind === 'closed' || entry.kind === 'recent') {
      const { title, position, project, disabledReason } = entry.hit;
      const label = position ? 'Closed tab ' + position : 'Recent chat';
      const description = [label, project, disabledReason].filter(Boolean).join(' · ');
      const Icon = entry.kind === 'closed' ? RotateCcw : MessageSquare;
      return (
        <div key={key} {...common} aria-label={title} aria-description={description}
          title={title + ' — ' + description}>
          <span className="palette-row-icon" aria-hidden="true"><Icon size={15} strokeWidth={1.7} /></span>
          <span className="palette-row-label">{title}</span>
          {disabled ? <span className="palette-row-reason">{disabledReason}</span>
            : <span className="palette-row-meta">{[project, position ? '#' + position : ''].filter(Boolean).join(' · ')}</span>}
        </div>
      );
    }
    const { session } = entry;
    const title = homeSessionTitle(session);
    const relative = formatRelativeTime(session.updated_at, now);
    const match = entry.reference ? 'ID match · ' : requestedId ? 'Text match · ' : '';
    const label = labels.get(entry);
    const named = label?.id ? title + ' ' + label.id : title;
    return (
      <div key={requestedId || ordinary ? selectionKey(entry) : key} {...common} title={`${named} — ${match}${session.workspace_path} · ${relative}`}
        aria-label={label ? `${named} — ${match}${label.project} · ${relative}` : undefined}
        aria-description={archiveBar ? 'Enter to restore and open. Shift Enter to unarchive without opening.' : undefined}
        onMouseDown={checkedArchive ? event => event.preventDefault() : undefined}
        onPointerDown={event => {
          pressedArchive.current = null;
          if (checkedArchive) {
            pressedRestore.current = event.button || event.ctrlKey || event.metaKey || event.altKey ||
              event.shiftKey || composing.current || !optionVisible(entry) ? false :
              { entry, source: inventory?.source, query };
          }
          // A second click may start while saving and finish after the row
          // was removed. Neither move focus nor open its replacement.
          if (archiveBar && pendingArchive.current) {
            event.preventDefault();
            pressedArchive.current = false;
            return;
          }
          if (!archiveBar || !event.shiftKey) return;
          pressedArchive.current = false;
          if (event.button || event.ctrlKey || event.metaKey || event.altKey ||
              composing.current || !optionVisible(entry)) return;
          event.preventDefault();
          pressedArchive.current = activate(entries.indexOf(entry)) ?? false;
        }}
        onPointerCancel={() => {
          if (archiveBar) pressedArchive.current = false;
          if (checkedArchive) pressedRestore.current = false;
        }}
        onClick={event => {
          const pressed = pressedArchive.current;
          pressedArchive.current = null;
          const restore = pressedRestore.current;
          pressedRestore.current = null;
          if (pressed !== null || (archiveBar && event.shiftKey)) {
            if (pressed && pressed === choice && entry === activeEntry && event.shiftKey && !event.ctrlKey &&
                !event.altKey && !event.metaKey && !event.button && event.detail <= 1) void unarchive();
            return;
          }
          if (checkedArchive && (event.button || event.shiftKey || event.altKey || event.metaKey || event.ctrlKey ||
              event.detail > 1 || ((event.detail || restore !== null) &&
                (!restore || restore.entry !== entry || restore.source !== inventory?.source || restore.query !== query)))) return;
          execute(entry);
        }}>
        <span className="palette-row-icon" aria-hidden="true"><MessageSquare size={15} strokeWidth={1.7} /></span>
        <span className="palette-row-label" dir={label ? 'auto' : undefined}>{title}</span>
        {label?.id && <bdi className="palette-session-id" dir="ltr">{label.id}</bdi>}
        <span className="palette-row-meta">{match}{label ? <bdi>{label.project}</bdi> : homeSessionProject(session)} · {relative}</span>
      </div>
    );
  }

  if (trees) {
    const current = trees.owner === owner && trees.generation === checkouts?.owner &&
      trees.path === checkoutProject?.path && trees.name === checkoutProject.name;
    return <PaletteWorktrees workspace={trees.path} access={current ? checkouts : undefined}
      initial={trees.initial} mac={mac} keymap={pickerKeymap} dismiss={onDismiss}
      back={backspace => {
        returnedWithBackspace.current = backspace;
        restore.current = trees.saved;
        setActiveKey(current ? trees.key : SCROLLED_AWAY);
        setTrees(null);
      }} />;
  }

  return (
    <div
      className="palette-backdrop"
      onMouseDown={(event) => {
        if (event.target === event.currentTarget) onDismiss();
      }}
    >
      <div
        className="palette-panel"
        data-project-browse={canBrowse || undefined}
        data-quick-scope={switcher ? selected : undefined}
        role="dialog"
        aria-modal="true"
        aria-label={display.title}
        onKeyDown={panelKey}
        onMouseDown={(event) => event.stopPropagation()}
      >
        <div className="palette-search" onMouseDown={focusFilterField}>
          {pick ? (
            <button type="button" className="palette-project-action" aria-label="Cancel project filter"
              title="Cancel project filter (Esc)" onMouseDown={(event) => event.preventDefault()} onClick={escape}>
              <ArrowLeft size={15} aria-hidden="true" /> Back
            </button>
          ) : drill ? (
            <button type="button" className="palette-project-action" title="Back to projects (Esc or Backspace in an empty search)"
              aria-label="Back to projects" onMouseDown={(event) => event.preventDefault()} onClick={goBack}>
              <ArrowLeft size={15} aria-hidden="true" /> Back
            </button>
          ) : <Search size={16} className="palette-search-icon" aria-hidden="true" />}
          {currentMode !== 'all' && !drill && !switcher && <span className="palette-scope">{display.title}</span>}
          <input
            ref={inputRef}
            type="text"
            className="palette-search-input"
            role="combobox"
            aria-label={drill ? hint + ' in ' + drill.path : hint}
            aria-keyshortcuts={[
              canFilter && !pick && filterShortcut,
              cycleScopes && SCOPE_KEYS,
              fileRoute && ariaKeyshortcuts(fileKeys.bindings.quickOpen.filter(chord =>
                fileKeys.byChord[chord] === 'quickOpen' && !chord.includes(' ')), mac),
              addFolder?.aria,
              homeShortcut && (mac ? 'Meta+Alt+N' : 'Control+Alt+N'),
              projectChoice && 'Alt+Enter',
              choice && 'Shift+Enter',
              worktreesAction && worktreesShortcut,
              sections.length > 1 && 'Alt+ArrowUp Alt+ArrowDown',
              mac && sections.length > 1 && 'Meta+ArrowUp Meta+ArrowDown',
              entries.length > 0 && pickerAliases(pickerKeymap),
              project && !query && 'Backspace',
            ].filter(Boolean).join(' ') || undefined}
            aria-description={[
              chooseResult && 'No result selected. Use the arrow keys to choose a match before pressing Enter.',
              picker && 'Choose a project to filter sessions. Escape returns to the previous search.',
              switcher && !picker && SCOPE_LABELS[selected] + (restoreChat
                ? '. Choose a session with the arrow keys. Enter restores and opens it.'
                : cycleScopes
                  ? '. Ctrl+Tab and Ctrl+Shift+Tab switch search scopes. Select Archived separately.'
                  : '. Tab to the search tabs, then use arrow keys and Enter to choose a scope.'),
              canFilter && !picker && 'Type project: to filter sessions by project.',
              selectedProject && 'Filtering sessions in ' + selectedProject.path + '. Backspace in an empty search clears the filter.',
              !requestedId && globalQuery && switcher && selected === 'quick' && onOpenMessage && !projectBlocked &&
                'Type two or more characters to search saved messages in this project.',
              sections.length > 1 && (mac ? 'Option' : 'Alt') + ' and Up or Down jump between sections.',
              drill && 'Backspace in an empty search returns to projects.',
              browseHistory && (partialArchive
                ? 'Tab to Browse all sessions. In Search, use Show archived and Older sessions.'
                : 'Only the latest 200 chats are listed. Tab to Browse all sessions for older chats.'),
            ].filter(Boolean).join(' ') || undefined}
            aria-expanded="true"
            aria-autocomplete="list"
            aria-controls={LISTBOX_ID}
            aria-activedescendant={activeOptionId}
            placeholder={globalQuery && switcher && selected === 'quick' && onOpenMessage && !projectBlocked
              ? 'Search projects, sessions, messages, files and settings' : hint}
            value={query}
            onChange={({ currentTarget: input }) => setQuery(input.value,
              input.selectionStart === input.selectionEnd ? input.selectionStart : null)}
            onSelect={({ currentTarget: input }) => {
              if (reserved && !pick && input.value === query) {
                const position = input.selectionStart === input.selectionEnd ? input.selectionStart : null;
                if (projectToken(query, position)?.saved.start !== inline?.saved.start) setActiveKey(null);
                setCaret(position);
              }
            }}
            onKeyDown={handleInputKeydown}
            onCompositionStart={() => setComposing(true)}
            onCompositionEnd={() => setComposing(false)}
            onBlur={() => setComposing(false)}
            autoComplete="off"
            autoCorrect="off"
            autoCapitalize="off"
            spellCheck={false}
          />
          {projectChoice && (
            <button type="button" className="palette-project-action"
              aria-label={`Browse chats in ${projectChoice.project.path}`} aria-keyshortcuts="Alt+Enter"
              title={`Browse chats in ${projectChoice.project.path} (Alt+Enter)`}
              onMouseDown={(event) => event.preventDefault()} onClick={() => browse(projectChoice)}>
              Browse chats <kbd aria-hidden="true">{browseShortcut}</kbd>
            </button>
          )}
          {worktreesAction && projectChoice && (
            <button type="button" className="palette-project-action palette-worktree-action"
              aria-label={`Browse worktrees in ${projectChoice.project.path}`} aria-keyshortcuts={worktreesShortcut}
              title={`Browse worktrees in ${projectChoice.project.path} (${worktreesShortcut})`}
              onMouseDown={event => event.preventDefault()} onClick={() => viewWorktrees(projectChoice)}>
              <GitBranch size={14} aria-hidden="true" /><span>Worktrees</span>
            </button>
          )}
          {canFilter && !pick && (!!filter || choices.length > 1 || inline) && (
            <button className="palette-project-action palette-project-filter" type="button"
              aria-label={'Filter by project, ' + (filter?.name ?? 'All projects')}
              aria-keyshortcuts={filterShortcut ?? undefined} aria-controls={LISTBOX_ID} aria-expanded={!!inline}
              title={(filter?.path ?? 'Filter by project') + ' · Type project:'}
              onMouseDown={(event) => event.preventDefault()} onClick={openFilter}>
              <FolderSearch size={14} aria-hidden="true" />
              <span>{filter?.name ?? 'All projects'}</span>
              <ChevronDown size={12} aria-hidden="true" />
            </button>
          )}
          {filtered ? (
            <button
              type="button"
              className="palette-clear"
              aria-label="Clear palette search"
              title="Clear search"
              onMouseDown={(event) => event.preventDefault()}
              onClick={() => {
                setQuery('');
                inputRef.current?.focus();
              }}
            >
              <X size={14} aria-hidden="true" />
            </button>
          ) : (
            <kbd className="palette-kbd" aria-hidden="true">
              esc
            </kbd>
          )}
        </div>

        {switcher && <QuickSwitchTabs selected={selected} choose={chooseScope} cycle={cycleScopes} />}
        {project && <div className="palette-project-path" title={project.path}>{project.path}</div>}
        <div className="palette-results" role={switcher ? 'tabpanel' : undefined}
          id={switcher ? QUICK_RESULTS : undefined} aria-labelledby={switcher ? quickScopeId(selected) : undefined}>
        <div
          className="palette-list"
          id={LISTBOX_ID}
          role="listbox"
          onWheelCapture={event => { pointer.current = { x: event.clientX, y: event.clientY }; }}
          onScroll={() => {
            if (activeEntry && !optionVisible(activeEntry, true)) setActiveKey(SCROLLED_AWAY);
          }}
          aria-label={hint}
        >
          {checkingClosed && <div className="palette-files-status" role="status">Checking closed tabs…</div>}
          {scoped.status ? (
            <div className="palette-empty" role="status"><p className="palette-empty-title">{scoped.status}</p></div>
          ) : project && (chats.loading || chats.unavailable || chats.error) ? (
            <div className="palette-empty" role="status">
              <p className="palette-empty-title">
                {chats.loading ? 'Loading recent chats…' : projectBlocked || (restoreChat && archiveBlocked) || (chats.error || inventory?.error
                  ? 'Could not load recent chats.' : 'This project is no longer available.')}
              </p>
              {!chats.loading && !projectBlocked && !(restoreChat && archiveBlocked) && (chats.error || onRefreshProjects) && (
                <button type="button" className="button palette-empty-clear" onClick={() => {
                  inputRef.current?.focus();
                  if (chats.error) setRetry((value) => value + 1);
                  else onRefreshProjects?.();
                }}>Retry</button>
              )}
            </div>
          ) : nothing ? (
            <div className="palette-empty" role="status">
              <p className="palette-empty-title">{picker && inventory?.loading ? 'Checking projects…'
                : picker && inventory?.error ? 'Could not verify these projects.'
                : partialArchive ? (filtered ? 'No matches in this list' : 'No archived sessions in this list')
                : browseHistory && filtered ? 'No matches in recent chats'
                : project && !restoreChat && !filtered ? 'No visible recent chats'
                : restoreChat && !filtered ? 'No archived sessions'
                : currentMode === 'closed' && !filtered
                ? 'No closed tabs or recent chats' : 'No matches'}</p>
              <p className="palette-empty-hint">
                {currentMode === 'closed' && !filtered ? 'Chats you close will appear here.' : fileQuery && filesError !== null
                  ? 'File search failed. Try a command or session title.'
                  : directFile ? 'Use the exact path of a file in this workspace.'
                  : requestedId ? 'Check the session ID or search by title.'
                  : includeSettings ? 'Try a page, setting, file or session title.' : display.empty}
              </p>
              {filtered && <button
                type="button"
                className="button palette-empty-clear"
                onClick={() => {
                  setQuery('');
                  inputRef.current?.focus();
                }}
              >
                Clear search
              </button>}
            </div>
          ) : order.map((kind) => {
            const rows = entries.filter((entry) => entry.kind === kind);
            const searchState = kind === 'file' && fileQuery && (filesLoading || filesError !== null);
            if (!rows.length && !searchState && kind !== 'message') return null;
            const headingId = `command-palette-${kind}s-heading`;
            return (
              <div key={kind} className={`palette-section palette-${kind}s`} role="group" aria-labelledby={headingId}>
                <div className="palette-section-heading" id={headingId}>{headings[kind]}</div>
                {kind === 'message' && messages.pending &&
                  <div className="palette-files-status" role="status">Searching messages…</div>}
                {kind === 'message' && messages.failed &&
                  <div className="palette-files-status is-error" role="status">Couldn’t verify message results.</div>}
                {searchState && (filesLoading ? (
                  <div className="palette-files-status" role="status">Searching files…</div>
                ) : (
                  <div className="palette-files-status is-error" role="status" title={filesError ?? undefined}>
                    Couldn&apos;t search workspace files.
                  </div>
                ))}
                {rows.map(renderRow)}
              </div>
            );
          })}
        </div>
        </div>

        {moreFiles && (
          <div className="palette-footer palette-steps palette-file-actions">
            <span role="status">{filesError ? 'File search failed' : 'Showing the first ' + PALETTE_FILE_LIMIT + ' files'}</span>
            <button type="button" className="button" ref={fileButton} data-search-files=""
              aria-description="Continue the current search in the workspace file picker"
              onPointerDown={event => {
                const plain = !event.button && !event.altKey && !event.ctrlKey && !event.metaKey && !event.shiftKey;
                filePress.current = { search, owner: plain && !composing.current ? fileOwnerKey() : null };
              }}
              onPointerCancel={() => { filePress.current = null; }}
              onMouseDown={event => {
                if (event.button) return;
                event.preventDefault();
                if (filePress.current?.owner) event.currentTarget.focus({ preventScroll: true });
              }}
              onKeyDown={event => {
                if (event.key !== 'Enter' && event.key !== ' ') return;
                if (event.repeat || event.altKey || event.ctrlKey || event.metaKey || event.shiftKey ||
                    event.getModifierState('AltGraph') || composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
                  event.preventDefault();
                  return;
                }
                filePress.current = { search, owner: fileOwnerKey() };
              }}
              onClick={event => {
                const down = filePress.current;
                filePress.current = null;
                const owner = fileOwnerKey();
                if (!owner || event.button || event.detail > 1 || event.altKey || event.ctrlKey || event.metaKey ||
                    event.shiftKey || ((down || event.detail) && (down?.search !== search || down.owner !== owner)) ||
                    !pickerAnchor(undefined, event.currentTarget)) return;
                onCommand('open-file', query);
              }}>
              Search in Quick Open
            </button>
          </div>
        )}
        {browseHistory && (
          <div className="palette-footer palette-steps palette-archive-actions">
            <span role="status">{partialArchive ? 'Older chats may be missing. Use Show archived in Search.'
              : 'Only the latest ' + HOME_SESSION_LIMIT + ' chats are listed.'}</span>
            <button type="button" className="button" data-browse-sessions=""
              disabled={archivePending}
              aria-description={'Open Search with an empty query in ' + (browseHistory.path ?? 'all projects')}
              onMouseDown={event => event.preventDefault()}
              onPointerDown={() => { browsePress.current = browseHistory; }}
              onPointerCancel={() => { browsePress.current = null; }}
              onKeyDown={event => {
                if (event.key !== 'Enter' && event.key !== ' ') return;
                if (event.repeat || event.altKey || event.shiftKey || event.ctrlKey || event.metaKey ||
                    composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
                  event.preventDefault();
                  return;
                }
                browsePress.current = browseHistory;
              }}
              onClick={event => {
                const down = browsePress.current;
                browsePress.current = null;
                if (pendingArchive.current || ((event.detail || down) && down !== browseHistory) || event.button || event.detail > 1 ||
                    event.metaKey || event.ctrlKey || event.altKey || event.shiftKey || composing.current ||
                    document.hidden || !event.currentTarget.isConnected || inputRef.current?.value !== browseHistory.query ||
                    event.currentTarget.closest('[hidden],[inert],[aria-hidden="true"]') ||
                    !event.currentTarget.closest('.palette-panel')?.contains(document.activeElement)) return;
                onBrowseSessions?.(browseHistory.path, browseHistory.source);
              }}>
              Browse all sessions
            </button>
          </div>
        )}
        {browseHistory && partialArchive && nothing ? null : archiveBar ? (
          <div className="palette-footer palette-steps palette-archive-actions">
            <span role="status">
              {archivePending ? 'Unarchiving…' : archiveFailed ? 'Could not verify the change. Try again.' :
                choice ? 'Enter to restore and open' : 'Use ↑↓ to select or Shift-click to unarchive.'}
            </span>
            <button type="button" className="button palette-unarchive" disabled={!choice || archivePending}
              aria-keyshortcuts="Shift+Enter" aria-description={choice ? homeSessionTitle(choice.row) : undefined}
              onMouseDown={event => event.preventDefault()}
              onPointerDown={() => { archiveButtonPress.current = choice; }}
              onPointerCancel={() => { archiveButtonPress.current = null; }}
              onKeyDown={event => {
                if (event.key !== 'Enter' && event.key !== ' ') return;
                if (event.repeat || composing.current || event.nativeEvent.isComposing || event.keyCode === 229) {
                  event.preventDefault();
                  return;
                }
                archiveButtonPress.current = choice;
              }}
              onClick={event => {
                const down = archiveButtonPress.current;
                archiveButtonPress.current = null;
                if ((event.detail && !down) || (down && down !== choice)) return;
                if (!event.button && event.detail <= 1 && !event.metaKey && !event.ctrlKey && !event.altKey) void unarchive();
              }}>
              <ArchiveRestore size={14} aria-hidden="true" />
              Unarchive without opening <kbd aria-hidden="true">⇧ ↵</kbd>
            </button>
          </div>
        ) : <div className="palette-footer palette-steps" aria-hidden="true">
          <span className="palette-footer-keys">
            <kbd>↑↓</kbd> {chooseResult ? 'choose a result' : 'navigate'}
          </span>
          {sections.length > 1 && (
            <span className="palette-footer-keys"><kbd>{mac ? '⌥' : 'Alt'} ↑↓</kbd> section</span>
          )}
          {activeKey !== SCROLLED_AWAY && ((!requestedId && requestedRoot === undefined && !directFile && !draftScope) || activeEntry) && (
            <span className="palette-footer-keys">
              <kbd>↵</kbd>
              {picker ? 'filter' : currentMode === 'archived' ? 'restore and open'
                : activeEntry?.kind === 'project' || activeEntry?.kind === 'draft' ? 'new thread' : 'open'}
            </span>
          )}
          <span className="palette-footer-keys">
            <kbd>esc</kbd>
            {picker || drill ? 'back' : 'close'}
          </span>
          {cycleScopes && (
            <span className="palette-footer-keys"><kbd>Ctrl+Tab</kbd> scope</span>
          )}
          {!picker && !drill && (currentMode === 'all' || currentMode === 'quick') && (
            <span className="palette-footer-keys"><kbd>&gt;</kbd> commands</span>
          )}
          <span className="palette-footer-brand">
            <CornerDownLeft size={11} aria-hidden="true" /> TruongCode
          </span>
        </div>}
      </div>
      {fileSequence.hint}
    </div>
  );
}
